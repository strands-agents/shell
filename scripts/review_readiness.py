"""Interpret published GitHub review signals for the current pull request revision."""

import re


def automated(author):
    return author.get('login') == 'strandly-the-agent' or (
        author.get('__typename') == 'Bot' and author.get('login') in ('github-actions', 'github-actions[bot]'))

VERDICT = re.compile(r'^assessment\s*:\s*(.+)', re.I)
SIGNOFF = re.compile(r'approve(?:d)?(?:\s*\(([^()]*)\))?', re.I)
# A reviewed commit inside the sign-off note: in backticks, or after "at", "head" or "sha:".
CITED = re.compile(r'`([0-9a-f]{7,40})`|\b(?:at|head|sha:?)\s+([0-9a-f]{7,40})\b', re.I)
BLOCKING = re.compile(r'^(?:\[blocking\]|blocking\s*:|blocker\s*:)', re.I)



def cited_commit(note):
    """Return the one commit a sign-off note names, or None if it names none or several."""
    found = {(quoted or bare).lower() for quoted, bare in CITED.findall(note or '')}
    return found.pop() if len(found) == 1 else None

def human(author):
    return (author or {}).get('__typename') == 'User' and not automated(author)


def strandly_evidence(events, head, verify_action=lambda event: False):
    for event in reversed(events):
        if not automated(event.get('author') or {}):
            continue
        first = (event.get('body') or '').strip().split('\n', 1)[0].replace('**', '')
        verdict = VERDICT.match(first)
        state = event.get('state')
        commit = (event.get('commit') or {}).get('oid')
        if not verdict and state not in ('APPROVED', 'CHANGES_REQUESTED', 'DISMISSED'):
            continue
        if state == 'DISMISSED':
            return 'Waiting for Strandly', None
        heading = verdict[1].split('. ', 1)[0].rstrip('.!') if verdict else ''
        signoff = SIGNOFF.fullmatch(heading)
        # A note in parentheses is a sign-off only when it names one commit, so
        # a conditional approval such as "Approve (once CI passes)" waits.
        note = signoff[1] if signoff else None
        cited = cited_commit(note)
        if state == 'CHANGES_REQUESTED' or (verdict and not signoff) or (note is not None and not cited):
            return 'Waiting for Strandly clearance', None
        # An issue comment has no GitHub-attested revision. Require the reviewed
        # commit in its sign-off line and ignore hashes in the rest of the body.
        if commit and commit != head or cited and not head.startswith(cited.lower()):
            return 'Waiting for Strandly on this commit', None
        if not commit and not cited:
            return 'Waiting for Strandly on this commit', None
        if event['author']['login'] != 'strandly-the-agent' and not verify_action(event):
            return 'Strandly assessment needs verification', None
        return '', event.get('submittedAt') or event.get('createdAt')
    return 'Waiting for Strandly', None


def review_evidence(history, verify_action=lambda event: False):
    for opinion in history.get('opinions', {}).get('nodes', []):
        if opinion['state'] == 'CHANGES_REQUESTED' and human(opinion.get('author')):
            return 'Human requested changes', None
    for thread in history['reviewThreads']['nodes']:
        if thread['isResolved']:
            continue
        for comment in thread['comments']['nodes']:
            if human(comment.get('author')) and BLOCKING.match(comment['body'].lstrip().replace('**', '')):
                return 'Human marked a discussion blocking', None
        if thread['comments']['pageInfo']['hasNextPage']:
            return 'Review discussion needs verification', None
    if history['reviewThreads']['pageInfo']['hasNextPage']:
        return 'Review discussions need verification', None
    return strandly_evidence(history['assessments']['nodes'], history['headRefOid'], verify_action)
