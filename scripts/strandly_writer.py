"""Publish authorized Strandly-Box requests as the team's registered GitHub account."""

import argparse
from functools import lru_cache
import json
import os
from pathlib import Path, PurePosixPath
import re
import subprocess
import tempfile
import time
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import HTTPRedirectHandler, Request, build_opener

# GitHub's immutable account IDs. Older requests used the Actions account.
STRANDLY_BOX_ID = 367254566
PUBLISHER_IDS = {STRANDLY_BOX_ID, 41898282}

PREFIX = {
    'strands-agents/box': 'feature/strandly-box-',
    'strands-agents/shell': 'agent-tasks/strandly-box-',
}

# Same types and lowercase subject as .github/workflows/pr-title.yml.
PR_TITLE_TYPES = ('feat', 'fix', 'docs', 'refactor', 'perf', 'test', 'build', 'ci', 'chore', 'revert')
PR_TITLE = re.compile(
    rf"(?:{'|'.join(PR_TITLE_TYPES)})"
    r'(?:\([^()\r\n]+\))?!?: [a-z].+'
)

MODEL_BUDGET_SECONDS = 600
MODEL_TIMEOUT_MESSAGE = (
    'Strandly-Box timed out preparing the proposal. Send a new mention to retry.'
)


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


def github_request(token, path, payload=None, method=None):
    request = Request(
        'https://api.github.com' + path,
        method=method,
        data=json.dumps(payload).encode() if payload is not None else None,
        headers={
            'Authorization': 'Bearer ' + token,
            'Accept': 'application/vnd.github+json',
            'Content-Type': 'application/json',
        },
    )
    with build_opener(NoRedirect()).open(request, timeout=20) as response:
        return json.load(response)


@lru_cache(maxsize=2)
def publisher_token(repo):
    # Read the credential only when an admitted request actually needs GitHub.
    name = 'strandly-box/github-publisher/' + repo.split('/')[1]
    result = subprocess.run(
        ['aws', 'secretsmanager', 'get-secret-value', '--secret-id', name,
         '--query', 'SecretString', '--output', 'text'],
        capture_output=True, text=True, timeout=25, check=True,
    )
    token = result.stdout.strip()
    if not re.fullmatch(r'github_pat_[A-Za-z0-9_]+', token):
        raise RuntimeError('Expected a fine-grained Strandly-Box publishing token')
    if os.environ.get('GITHUB_ACTIONS') == 'true':
        print(f'::add-mask::{token}', flush=True)
    if github_request(token, '/user').get('id') != STRANDLY_BOX_ID:
        raise RuntimeError('Expected the registered Strandly-Box publishing account')
    return token


def api(repo, path, payload=None, method=None):
    if repo not in PREFIX or repo != os.environ['GITHUB_REPOSITORY']:
        raise ValueError('Unsupported repository')
    endpoint = '/graphql' if path == '/graphql' else f'/repos/{repo}{path}'
    return github_request(publisher_token(repo), endpoint, payload, method)


def broker(op, *, call_timeout=None, **args):
    with tempfile.TemporaryDirectory() as tmp:
        event, result = Path(tmp) / 'event', Path(tmp) / 'result'
        event.write_text(json.dumps(dict(op=op, **args)))
        call = subprocess.run(
            [
                'aws',
                'lambda',
                'invoke',
                '--function-name',
                os.environ['STRANDLY_WRITE_BROKER'],
                '--payload',
                f'fileb://{event}',
                '--output',
                'json',
                str(result),
            ],
            capture_output=True,
            timeout=call_timeout,
        )
        if call.returncode:
            raise RuntimeError('Factory write broker failed')
        try:
            if json.loads(call.stdout).get('FunctionError'):
                raise RuntimeError('Factory write broker failed')
            return json.loads(result.read_text())
        except json.JSONDecodeError as exc:
            raise RuntimeError('Factory write broker returned invalid JSON') from exc


def validate_title(title, *, conventional):
    if (
        not isinstance(title, str)
        or not 0 < len(title) <= 240
        or not title.strip()
        or not title.isprintable()
        or (conventional and not PR_TITLE.fullmatch(title))
    ):
        raise ValueError('Invalid pull request title')


def valid_plan(plan, action):
    if action == 'comment':
        if (
            not isinstance(plan, dict)
            or not isinstance(plan.get('body'), str)
            or not 0 < len(plan['body'].strip()) <= 55000
        ):
            raise ValueError('The agent returned an invalid comment')
        return
    validate_title(
        plan.get('title') if isinstance(plan, dict) else None, conventional=action == 'pr'
    )
    if not isinstance(plan.get('body'), str) or len(plan['body']) > 55000:
        raise ValueError('Invalid pull request body')
    files = plan.get('files', {})
    if action == 'edit':
        if files:
            raise ValueError('A metadata edit cannot change files')
        return
    if (
        not isinstance(files, dict)
        or not 1 <= len(files) <= 64
        or len(json.dumps(plan).encode()) > 225000
    ):
        raise ValueError('Invalid file changes')
    for name, value in files.items():
        parts = PurePosixPath(name).parts
        if (
            not name
            or name.startswith('/')
            or str(PurePosixPath(name)) != name
            or not name.isprintable()
            or '\\' in name
            or any(p.lower() in {'.git', '.github', '..'} for p in parts)
            or name.lower() in {'codeowners', 'docs/codeowners'}
            or (value is not None and not isinstance(value, str))
        ):
            raise ValueError('Unsupported file change')


def get_ref(repo, branch):
    try:
        return api(repo, '/git/ref/heads/' + branch)['object']['sha']
    except HTTPError as exc:
        if exc.code != 404:
            raise
        return None


def target_pr(repo, number, own_branch=False):
    pr = api(repo, f'/pulls/{number}')
    if pr['state'] != 'open':
        raise ValueError('The target PR has closed')
    if own_branch and (
        pr['head']['repo']['full_name'] != repo
        or pr['base']['ref'] != 'main'
        or pr['user'].get('id') not in PUBLISHER_IDS
        or not re.fullmatch(re.escape(PREFIX[repo]) + '[0-9a-f]{64}', pr['head']['ref'])
    ):
        raise ValueError('Code updates require an open Strandly-Box branch')
    return pr


def comment(repo, number, text, marker):
    path = f'/issues/{number}/comments'
    page = 1
    while True:
        comments = api(repo, f'{path}?per_page=100&page={page}')
        for item in comments:
            if item['user'].get('id') in PUBLISHER_IDS and item['body'].endswith(marker):
                return item['html_url']
        if len(comments) < 100:
            return api(repo, path, {'body': f'{text}\n\n{marker}'})['html_url']
        page += 1


def generate(request, revision, claim):
    deadline = time.monotonic() + MODEL_BUDGET_SECONDS

    def invoke(op, **args):
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise ValueError(MODEL_TIMEOUT_MESSAGE)
        try:
            return broker(op, **claim, **args, call_timeout=remaining)
        except subprocess.TimeoutExpired as exc:
            # This is the local proposal deadline, distinct from an AWS service error.
            raise ValueError(MODEL_TIMEOUT_MESSAGE) from exc

    start = invoke('prepare', revision=revision)
    if start.get('status') != 'accepted' or not start.get('taskId'):
        raise RuntimeError('Strandly-Box did not accept the task')
    while True:
        result = invoke('poll', task_id=start['taskId'])
        if result.get('status') == 'completed':
            text = (result.get('lastTurnResult') or result.get('result') or '').strip()
            fenced = re.fullmatch(r'```(?:json)?\s*\n(.*)\n```', text, re.S)
            plan = json.loads(fenced[1] if fenced else text)
            valid_plan(plan, request['action'])
            return plan
        if result.get('status') in {'failed', 'cancelled'}:
            raise ValueError('Strandly-Box could not finish the proposal. Send a new mention to retry.')
        if result.get('status') != 'running':
            raise RuntimeError('Unexpected Strandly-Box task status')
        time.sleep(min(5, max(0, deadline - time.monotonic())))


def authorized(request, claim):
    result = broker('authorize', **claim)
    if result.get('status') != 'authorized' or result['request']['repo'] != request['repo']:
        raise PermissionError('Box maintainer access is required')
    return result['request']


def make_commit(repo, base, files, message):
    parent = api(repo, '/git/commits/' + base)
    tree = api(repo, '/git/trees/' + parent['tree']['sha'] + '?recursive=1')
    if tree['truncated']:
        raise ValueError('Cannot validate file types against an incomplete tree')
    entries = {e['path']: e for e in tree['tree']}
    changes = []
    for path, content in files.items():
        entry = entries.get(path, {})
        if entry.get('mode', '100644') not in ('100644', '100755') or (content is None and not entry):
            raise ValueError('Cannot edit this Git tree entry')
        if any(
            entries.get(str(p), {}).get('type', 'tree') != 'tree' for p in PurePosixPath(path).parents
        ):
            raise ValueError('Cannot edit below a file')
        data = {'content': content} if content is not None else {'sha': None}
        changes.append(dict(path=path, type='blob', mode=entry.get('mode', '100644'), **data))
    new_tree = api(repo, '/git/trees', {'base_tree': parent['tree']['sha'], 'tree': changes})['sha']
    if new_tree == parent['tree']['sha']:
        raise ValueError('The proposal has no file changes')
    return api(repo, '/git/commits', {'message': message, 'tree': new_tree, 'parents': [base]})['sha']


def prepare_record(r, claim, marker, credit):
    repo, action, number = r['repo'], r['action'], r['number']
    pr = target_pr(repo, number, action == 'update') if action != 'pr' else None
    base = pr['head']['sha'] if pr else get_ref(repo, 'main')
    plan = generate(r, base, claim)
    authorized(r, claim)
    if action == 'comment':
        return broker('record', **claim, record={'body': plan['body']})['record']
    record = dict(title=plan['title'], body=f"{credit}\n\n{plan['body']}\n\n{marker}")
    if action == 'pr' and r['source'] == 'github':
        record['body'] = (
            f"{credit}\n\nRequested in #{r['origin_number']}.\n\n{plan['body']}\n\n{marker}"
        )
    if action == 'edit':
        creator = re.match(
            r'^Requested by @[A-Za-z0-9_-]+ via (?:GitHub|Slack)\. Prepared by Strandly-Box\.',
            pr.get('body') or '',
        )
        if creator and pr['user'].get('id') in PUBLISHER_IDS:
            record['body'] = creator[0] + '\n\n' + record['body']
        record['previous_body'] = pr['body'] or ''
        record['previous_title'] = pr['title']
    else:
        record['base'] = base
        record['commit'] = make_commit(
            repo, base, plan['files'], f"{plan['title']}\n\n{credit}\n\n{marker}"
        )
        record['branch'] = pr['head']['ref'] if pr else PREFIX[repo] + r['request_id']
    return broker('record', **claim, record=record)['record']


def return_to_draft(repo, node_id):
    # A maintainer marking the result ready triggers the normal base-branch review workflows.
    mutation = (
        'mutation($id: ID!) { convertPullRequestToDraft(input: {pullRequestId: $id}) '
        '{ pullRequest { isDraft } } }'
    )
    result = api(repo, '/graphql', {'query': mutation, 'variables': {'id': node_id}})
    if (
        not ((result.get('data') or {}).get('convertPullRequestToDraft') or {})
        .get('pullRequest', {})
        .get('isDraft')
    ):
        raise RuntimeError('Could not return the pull request to draft')


def publish(r):
    repo, action, number = r['repo'], r['action'], r['number']
    if (
        repo != os.environ['GITHUB_REPOSITORY']
        or repo not in PREFIX
        or action not in {'pr', 'comment', 'edit', 'update'}
        or not re.fullmatch('[0-9a-f]{64}', r['request_id'])
        or not re.fullmatch('[0-9a-f]{32}', r['lease'])
    ):
        raise ValueError('Invalid request or repository')
    claim = {k: r[k] for k in ('request_id', 'lease')}
    r = authorized(r, claim)
    if not re.fullmatch(r'[a-zA-Z0-9][a-zA-Z0-9_-]{0,38}', r['requester_login']):
        raise ValueError('Missing verified requester')
    marker = f'<!-- strandly-box:{r["request_id"]} -->'
    source = 'Slack' if r['source'] == 'slack' else 'GitHub'
    credit = f'Requested by @{r["requester_login"]} via {source}. Prepared by Strandly-Box.'
    if action == 'edit':
        credit = 'Edit ' + credit[0].lower() + credit[1:]
    record = r.get('record') or prepare_record(r, claim, marker, credit)
    authorized(r, claim)
    if action == 'pr':
        validate_title(record.get('title'), conventional=True)
    if action == 'comment':
        url = comment(repo, number, credit + '\n\n' + record['body'], marker)
    else:
        if action == 'edit':
            pr = target_pr(repo, number)
            if (pr['title'], pr['body'] or '') == (record['title'], record['body']):
                url = pr['html_url']
            elif (pr['title'], pr['body'] or '') == (record['previous_title'], record['previous_body']):
                if pr['title'] != record['title']:
                    validate_title(record['title'], conventional=True)
                url = api(
                    repo,
                    f'/pulls/{number}',
                    {'title': record['title'], 'body': record['body']},
                    'PATCH',
                )['html_url']
            else:
                raise ValueError('PR details changed after the request was prepared')
        else:
            branch = record['branch']
            current = get_ref(repo, branch)
            if action == 'pr':
                if current is None:
                    api(repo, '/git/refs', {'ref': 'refs/heads/' + branch, 'sha': record['commit']})
                elif current != record['commit']:
                    raise ValueError('The proposed branch already contains different changes')
                query = urlencode({'head': 'strands-agents:' + branch, 'base': 'main', 'state': 'all'})
                matches = api(repo, '/pulls?' + query)
                if matches and (
                    matches[0]['user'].get('id') not in PUBLISHER_IDS
                    or matches[0]['head']['repo']['full_name'] != repo
                ):
                    raise ValueError('Unexpected pull request owner')
                result = (
                    matches[0]
                    if matches
                    else api(
                        repo,
                        '/pulls',
                        dict(
                            head=branch,
                            base='main',
                            draft=True,
                            title=record['title'],
                            body=record['body'],
                        ),
                    )
                )
                url = result['html_url']
            else:
                pr = target_pr(repo, number, True)
                if branch != pr['head']['ref'] or current not in {record['base'], record['commit']}:
                    raise ValueError('The pull request changed during preparation')
                if current != record['commit']:
                    if not pr['draft']:
                        return_to_draft(repo, pr['node_id'])
                    api(
                        repo,
                        '/git/refs/heads/' + branch,
                        {'sha': record['commit'], 'force': False},
                        'PATCH',
                    )
                url = pr['html_url']
    broker('finish', **claim, url=url)
    if r['source'] == 'github' and action != 'comment':
        comment(repo, r['origin_number'], credit + '\n\n' + url, marker)
    broker('delivered', **claim)


PUBLIC_ERRORS = {
    MODEL_TIMEOUT_MESSAGE,
    'Code updates require an open Strandly-Box branch',
    'The target PR has closed',
    'The pull request changed during preparation',
    'PR details changed after the request was prepared',
    'The proposal has no file changes',
    'Unsupported file change',
    'Invalid pull request title',
    'The agent returned an invalid comment',
    'Strandly-Box could not finish the proposal. Send a new mention to retry.',
}


def deliver_receipt(repo, r, claim):
    if r['source'] == 'github' and (r['action'] != 'comment' or r['receipt'].get('error')):
        marker = f'<!-- strandly-box:{r["request_id"]} -->'
        comment(repo, r['origin_number'], r['receipt']['message'], marker)
    broker('delivered', **claim)


def main(enqueue_only=False):
    repo = os.environ['GITHUB_REPOSITORY']
    if repo not in PREFIX or os.environ['GITHUB_REF'] != 'refs/heads/main':
        raise ValueError('A trusted default branch is required')
    if enqueue_only:
        if os.environ['GITHUB_EVENT_NAME'] not in ('issues', 'issue_comment'):
            raise ValueError('A GitHub issue or comment event is required')
        event = json.loads(Path(os.environ['GITHUB_EVENT_PATH']).read_text())
        minimal = {
            k: event[k] for k in ('action', 'sender', 'repository', 'issue', 'comment') if k in event
        }
        result = broker('github', event=minimal)
        queued = 'yes' if result['status'] == 'queued' else 'no'
        with Path(os.environ['GITHUB_OUTPUT']).open('a') as output:
            output.write(f'queued={queued}\n')
        return
    result = broker('claim')
    if result['status'] != 'authorized':
        return
    r = result['request']
    claim = {key: r[key] for key in ('request_id', 'lease')}
    if 'receipt' in r:
        deliver_receipt(repo, r, claim)
        return
    try:
        publish(r)
    except PermissionError:
        # The broker has already closed a revoked request.
        return
    except (ValueError, HTTPError) as exc:
        if isinstance(exc, HTTPError) and exc.code not in (404, 422):
            raise
        reason = 'The target or proposed change was invalid. Check the target PR and retry with a new mention.'
        if type(exc) is ValueError and str(exc) in PUBLIC_ERRORS:
            reason = str(exc)
        receipt = broker('failed', **claim, reason=reason)
        if receipt.get('status') == 'pending':
            deliver_receipt(repo, dict(r, receipt=receipt['receipt']), claim)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--enqueue-only', action='store_true')
    main(parser.parse_args().enqueue_only)
