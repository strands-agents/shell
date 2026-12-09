"""Collect a read-only snapshot of open Shell pull requests for a review report."""

import argparse
from datetime import datetime, timedelta
from functools import lru_cache
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
from pathlib import Path
import time
from zoneinfo import ZoneInfo

from review_publication import gh, publication_evidence
from review_readiness import automated, human, review_evidence


REPO = "strands-agents/shell"
OPEN = """query($endCursor: String) { repository(owner:"strands-agents", name:"shell") {
  pullRequests(states:OPEN,first:25,after:$endCursor) {
    pageInfo { hasNextPage endCursor }
    nodes { number title body author { login } labels(first:100) {nodes {name}} isDraft reviewDecision mergeable headRefOid baseRefName
      latestOpinionatedReviews(first:10,writersOnly:true) { nodes { state author { login __typename } } pageInfo { hasNextPage endCursor } }
    }
  }
}}"""
WRITER_REVIEWS = """query($number:Int!,$cursor:String!) { repository(owner:"strands-agents", name:"shell") {
  pullRequest(number:$number) {
    latestOpinionatedReviews(first:100,after:$cursor,writersOnly:true) { nodes { state author { login __typename } } pageInfo { hasNextPage endCursor } }
  }
}}"""
HISTORY = """query($number: Int!) { repository(owner:"strands-agents", name:"shell") {
  pullRequest(number:$number) { id number title body createdAt headRefOid baseRefName
    author { login } labels(first:100) { nodes { name } }
    assessments:timelineItems(last:50,itemTypes:[ISSUE_COMMENT,PULL_REQUEST_REVIEW]) { pageInfo {hasPreviousPage startCursor} nodes {
      ... on IssueComment { author {login __typename} url lastEditedAt createdAt body }
      ... on PullRequestReview { author {login __typename} state url lastEditedAt submittedAt body commit {oid} }
    } }
    opinions:latestOpinionatedReviews(first:100) { pageInfo {hasNextPage endCursor} nodes { state author {login __typename} } }
    reviewThreads(first:50) { pageInfo {hasNextPage endCursor} nodes { id isResolved
      comments(first:20) {pageInfo {hasNextPage endCursor} nodes {author {login __typename} body}} } }
    timelineItems(last:100,itemTypes:[READY_FOR_REVIEW_EVENT,REOPENED_EVENT,
      HEAD_REF_FORCE_PUSHED_EVENT,BASE_REF_CHANGED_EVENT,REVIEW_DISMISSED_EVENT,PULL_REQUEST_REVIEW]) {
      pageInfo { hasPreviousPage } nodes { __typename
        ... on ReadyForReviewEvent { createdAt } ... on ReopenedEvent { createdAt }
        ... on HeadRefForcePushedEvent { createdAt } ... on BaseRefChangedEvent { createdAt }
        ... on ReviewDismissedEvent { createdAt } ... on PullRequestReview { state submittedAt }
      }
    }
  }
}}"""


def open_requests():
    pages = json.loads(gh("api", "graphql", "--paginate", "--slurp", "-f", f"query={OPEN}").stdout)
    requests = {}
    for page in pages:
        for pr in page["data"]["repository"]["pullRequests"]["nodes"]:
            if pr.get("latestOpinionatedReviews") is not None:
                pr["writerDecision"] = writer_decision(pr)
            requests[pr["number"]] = pr
    return requests


def writer_decision(pr):
    approved = False
    reviews = pr["latestOpinionatedReviews"]
    while True:
        for review in reviews["nodes"]:
            author = review.get("author") or {}
            if automated(author) or author.get("__typename") == "Bot":
                continue
            if review["state"] == "CHANGES_REQUESTED":
                return 'CHANGES_REQUESTED'
            approved |= review["state"] == "APPROVED"
        if not reviews["pageInfo"]["hasNextPage"]:
            return 'APPROVED' if approved else None
        response = gh("api", "graphql", "-f", f"query={WRITER_REVIEWS}", "-F", f"number={pr['number']}",
                      "-f", f"cursor={reviews['pageInfo']['endCursor']}")
        reviews = json.loads(response.stdout)["data"]["repository"]["pullRequest"]["latestOpinionatedReviews"]


def blocked(pr):
    return bool(workflow_reason(pr)) or already_reviewed(pr)


def already_reviewed(pr):
    if pr.get('writerDecision') == 'CHANGES_REQUESTED' or pr['reviewDecision'] == 'CHANGES_REQUESTED':
        return False
    if pr['reviewDecision'] == 'APPROVED':
        return pr.get('writerDecision', 'APPROVED') == 'APPROVED'
    return pr['reviewDecision'] is None and pr.get('writerDecision') == 'APPROVED'


def workflow_reason(pr):
    if pr['isDraft']:
        return 'Draft'
    if pr['mergeable'] == 'CONFLICTING':
        return 'Merge conflict'
    if pr.get('writerDecision') == 'CHANGES_REQUESTED':
        return 'Human requested changes'
    if pr['reviewDecision'] == 'CHANGES_REQUESTED':
        return 'Changes requested'
    return ''


def candidate(pr):
    return not blocked(pr)


def required_checks(number):
    result = gh("pr", "checks", str(number), "--repo", REPO, "--required", "--json", "name,bucket,completedAt", check=False)
    if not result.stdout.strip() and ("no required checks reported" in result.stderr.lower() or "no checks reported" in result.stderr.lower()):
        return None
    if not result.stdout.strip() or result.returncode not in (0, 1, 8):
        result.check_returncode()
    checks = json.loads(result.stdout)
    if not any(check["name"] == "CI Gate" for check in checks):
        return None
    if any(c["bucket"] != "pass" for c in checks):
        failed = any(c['bucket'] in ('fail', 'cancel', 'skipping') for c in checks)
        return {"blocked": True, "reason": 'Required checks failed or skipped' if failed else 'Required checks pending'}
    if any(not c["completedAt"] for c in checks):
        return None
    return {"checks": sorted([c["name"], c["completedAt"]] for c in checks)}


def complete_connection(owner, field, node_type, selection, backwards=False):
    connection = owner[field]
    flag = 'hasPreviousPage' if backwards else 'hasNextPage'
    cursor = 'startCursor' if backwards else 'endCursor'
    while connection.get('pageInfo', {}).get(flag):
        query = ('query($id:ID!,$cursor:String!){node(id:$id){... on ' + node_type +
                 '{page:' + selection + '}}}')
        response = gh('api', 'graphql', '-f', f'query={query}', '-f', f'id={owner["id"]}',
                      '-f', f'cursor={connection["pageInfo"][cursor]}')
        page = json.loads(response.stdout)['data']['node']['page']
        if backwards:
            connection['nodes'][:0] = page['nodes']
        else:
            connection['nodes'].extend(page['nodes'])
        connection['pageInfo'] = page['pageInfo']


# Include merges between snapshots. The most recently updated PRs come first,
# so updates older than the report window end pagination without a search cap.
APPROVAL_REVIEWS = 'latestOpinionatedReviews(first:100,writersOnly:true,after:$cursor) '
APPROVAL_FIELDS = '{pageInfo{hasNextPage endCursor} nodes{state submittedAt author{login __typename}}}'
RECENT = """query($name:String!, $after:String) { repository(owner:"strands-agents",name:$name) {
  pullRequests(first:50,states:[OPEN,MERGED],orderBy:{field:UPDATED_AT,direction:DESC},after:$after) {
    pageInfo{hasNextPage endCursor} nodes{id number state updatedAt mergedAt reviewDecision author{login}
      reviews:latestOpinionatedReviews(first:100,writersOnly:true) """ + APPROVAL_FIELDS + '}}}}'


class SnapshotChanged(RuntimeError):
    """GitHub returned newer evidence than the snapshot can describe."""


def epoch(iso_time):
    return int(datetime.fromisoformat(iso_time.replace('Z', '+00:00')).timestamp())


def report_approvals(observed):
    now = datetime.fromtimestamp(observed, ZoneInfo('America/Los_Angeles'))
    start = now.replace(hour=5, minute=0, second=0, microsecond=0)
    if now < start:
        start -= timedelta(days=1)
    since = int(start.timestamp())
    approvals = {}
    cursor = []
    while True:
        response = gh('api', 'graphql', '-f', f'query={RECENT}', '-f', f'name={REPO.split("/")[1]}', *cursor)
        page = json.loads(response.stdout)['data']['repository']['pullRequests']
        for pr in page['nodes']:
            updated = epoch(pr['updatedAt'])
            merged = epoch(pr['mergedAt']) if pr['mergedAt'] else None
            if updated > observed or (merged is not None and merged > observed):
                raise SnapshotChanged('A pull request changed during approval collection')
            if updated < since:
                return approvals
            if pr['state'] == 'OPEN' and pr['reviewDecision'] in ('REVIEW_REQUIRED', 'CHANGES_REQUESTED'):
                continue
            complete_connection(pr, 'reviews', 'PullRequest', APPROVAL_REVIEWS + APPROVAL_FIELDS)
            opinions = [r for r in pr['reviews']['nodes'] if human(r['author']) and
                        r['author']['login'] != 'strandly-box' and r['author']['login'] != (pr['author'] or {}).get('login')]
            if any(r['submittedAt'] and epoch(r['submittedAt']) > observed for r in opinions):
                raise SnapshotChanged('A reviewer submitted a new opinion during approval collection')
            if pr['state'] == 'OPEN' and any(r['state'] == 'CHANGES_REQUESTED' for r in opinions):
                continue
            cutoff = merged if merged is not None else observed
            reviewers = {}
            for review in opinions:
                if review['state'] == 'APPROVED' and review['submittedAt']:
                    timestamp = epoch(review['submittedAt'])
                    if since <= timestamp <= cutoff:
                        reviewers[review['author']['login']] = timestamp
            if reviewers:
                approvals[str(pr['number'])] = {'merged': pr['state'] == 'MERGED', 'reviewers': reviewers}
        if not page['pageInfo']['hasNextPage']:
            return approvals
        cursor = ['-f', f'after={page["pageInfo"]["endCursor"]}']


def complete_reviews(history):
    complete_connection(history, 'assessments', 'PullRequest',
        'timelineItems(last:100,before:$cursor,itemTypes:[ISSUE_COMMENT,PULL_REQUEST_REVIEW]) '
        '{pageInfo{hasPreviousPage startCursor} nodes{'
        '... on IssueComment{author{login __typename} url lastEditedAt createdAt body} '
        '... on PullRequestReview{author{login __typename} state url lastEditedAt submittedAt body commit{oid}}}}', True)
    if 'opinions' in history:
        complete_connection(history, 'opinions', 'PullRequest', 'latestOpinionatedReviews(first:100,after:$cursor) '
                            '{pageInfo{hasNextPage endCursor} nodes{state author{login __typename}}}')
    complete_connection(history, 'reviewThreads', 'PullRequest', 'reviewThreads(first:100,after:$cursor) '
        '{pageInfo{hasNextPage endCursor} nodes{id isResolved comments(first:20){pageInfo{hasNextPage endCursor} '
        'nodes{author{login __typename} body}}}}')
    for thread in history['reviewThreads']['nodes']:
        if not thread['isResolved']:
            complete_connection(thread, 'comments', 'PullRequestReviewThread', 'comments(first:100,after:$cursor) '
                '{pageInfo{hasNextPage endCursor} nodes{author{login __typename} body}}')


@lru_cache(maxsize=256)
def posted_by_strandly(url, timestamp):
    return bool(publication_evidence(url, timestamp, gh, receipt_only=True))


def verified_action(event):
    timestamp = event.get('submittedAt') or event.get('createdAt')
    return bool(timestamp and event.get('url') and not event.get('lastEditedAt')
                and posted_by_strandly(event['url'], timestamp))


def check_candidate(pr):
    checks = required_checks(pr["number"])
    if not checks or checks.get("blocked"):
        return checks
    response = gh("api", "graphql", "-f", f"query={HISTORY}", "-F", f"number={pr['number']}")
    history = json.loads(response.stdout)["data"]["repository"]["pullRequest"]
    if not history or revision(history) != revision(pr):
        return None
    complete_reviews(history)
    reason, approved_at = review_evidence(history, verified_action)
    # Raw review and discussion bodies stay in the collector.
    del history['assessments'], history['reviewThreads']
    history.pop('opinions', None)
    if reason:
        return {'reason': reason, 'history': history}
    if approved_at:
        history["strandlyApprovedAt"] = approved_at
    return {"history": history, **checks}


def revision(pr):
    return pr["headRefOid"], pr["baseRefName"]


def collect():
    before = open_requests()
    candidates = [n for n in before if candidate(before[n])]
    with ThreadPoolExecutor(max_workers=5) as pool:
        checked = dict(zip(candidates, pool.map(check_candidate, (before[n] for n in candidates))))
    after = open_requests()
    if any(candidate(pr) and pr["mergeable"] == "UNKNOWN" for pr in after.values()):
        time.sleep(2)
        after = open_requests()
    blocked_numbers = {n for n, pr in after.items() if blocked(pr) or (n in before and blocked(before[n]))}
    ready = {}
    reasons = {}
    for number, result in checked.items():
        current = after.get(number)
        if not result or not current or revision(current) != revision(before[number]):
            continue
        if result.get('reason'):
            reasons[number] = result['reason']
            blocked_numbers.add(number)
        if result.get("blocked"):
            blocked_numbers.add(number)
        elif not result.get('reason') and candidate(current) and current["mergeable"] == "MERGEABLE":
            ready[number] = result
    # A maintainer can rerun CI on the same commit while we read review history.
    rows = []
    with ThreadPoolExecutor(max_workers=5) as pool:
        for number, latest in zip(ready, pool.map(check_candidate, (after[n] for n in ready))):
            if latest and (latest.get("blocked") or latest.get("reason")):
                blocked_numbers.add(number)
                reasons[number] = latest.get('reason', 'Required checks pending')
            elif latest and latest["checks"] == ready[number]["checks"]:
                rows.append(latest)
    ready_numbers = {row['history']['number'] for row in rows}
    waiting = []
    for number, pr in sorted(after.items()):
        if number in ready_numbers or already_reviewed(pr):
            continue
        reason = workflow_reason(pr) or reasons.get(number) or 'Waiting for verified checks and review'
        if number not in before or revision(before[number]) != revision(pr):
            reason = 'Checking latest commit'
        waiting.append({'number': number, 'title': pr.get('title', ''), 'headRefOid': pr['headRefOid'],
                        'author': pr.get('author'), 'labels': pr.get('labels', {'nodes': []}),
                        'body': pr.get('body', '')[:1000], 'reason': reason})
    return {"waiting": waiting, "source": "github-actions", "repository": REPO, "observed": int(time.time()), "rows": rows,
            "open_numbers": sorted(after), "blocked_numbers": sorted(blocked_numbers)}


def review_checks(snapshot):
    rows = snapshot["rows"]
    if not isinstance(rows, list):
        raise ValueError("Expected a list of ready pull requests")
    return sorted((row.get("history", row)["number"], sorted(row["checks"])) for row in rows)


def verify_preview(snapshot, preview):
    if snapshot.get("approvals") != preview.get("approvals"):
        raise ValueError("The publisher returned different reviewer credit")
    if snapshot.get("repository") != REPO or preview.get("repository") != REPO:
        raise ValueError("The snapshot and preview must both identify the Shell repository")
    if (snapshot.get('waiting') != preview.get('waiting')
            or review_checks(snapshot) != review_checks(preview)
            or sorted(snapshot["open_numbers"]) != sorted(preview["open_numbers"])
            or sorted(snapshot["blocked_numbers"]) != sorted(preview["blocked_numbers"])):
        raise ValueError("The preview differs from the submitted pull requests or required checks")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--publish", action="store_true", help="Allow the receiver to publish this snapshot.")
    mode.add_argument("--verify-preview", type=Path, help="Compare an existing snapshot with a publisher or desktop preview.")
    args = parser.parse_args()
    if args.verify_preview is not None:
        snapshot = json.loads(args.output.read_text(encoding="utf-8"))
        verify_preview(snapshot, json.loads(args.verify_preview.read_text(encoding="utf-8")))
    else:
        for attempt in range(2):
            snapshot = collect()
            try:
                snapshot["approvals"] = report_approvals(snapshot["observed"])
                break
            except SnapshotChanged:
                if attempt:
                    raise
        snapshot["preview"] = not args.publish
        args.output.write_text(json.dumps(snapshot, separators=(",", ":")), encoding="utf-8")
    checks = review_checks(snapshot)
    ready = [number for number, _ in checks]
    print(f"Ready ({len(ready)}): {ready}")
    for name, values in (("required checks", checks), ("open", sorted(snapshot["open_numbers"])),
                         ("blocked", sorted(snapshot["blocked_numbers"]))):
        print(f"{name} SHA-256: {hashlib.sha256(json.dumps(values).encode()).hexdigest()}")


if __name__ == "__main__":
    main()
