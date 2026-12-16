"""Identify the review workflow and the commit behind a published GitHub summary."""

from datetime import datetime, timedelta
import json
import os
import re
import subprocess
import sys

REPO = "strands-agents/shell"
WORKFLOW = "auto-strandly-review.yml"
REVIEW_EVENTS = {'workflow_dispatch'}


def gh(*args, check=True):
    return subprocess.run(["gh", *args], capture_output=True, text=True, timeout=60, check=check)


def parser_review_head(log, number):
    """Read the pinned input for a successful reviewer setup on this PR."""
    timestamp = r'^\d{4}-\d\d-\d\dT[\d:.]+Z '
    groups = re.findall(timestamp + r'##\[group\]Run strands-agents/devtools/strands-command/actions/'
                        r'strands-input-parser@[^\n]+\n(.*?)' + timestamp + r'##\[endgroup\]$', log, re.M | re.S)
    if len(groups) != 1:
        return None
    heads = re.findall(timestamp + r'  head_sha: ([0-9a-f]{40})$', groups[0], re.M)
    targets = re.findall(timestamp + r'Building prompts - mode: ([\w-]+), issue: (\d+), is PR: (\w+)$', log, re.M)
    if len(heads) == 1 and targets == [('reviewer', str(number), 'true')]:
        return heads[0]
    return None


def trusted_run(run):
    return (run['path'] == f'.github/workflows/{WORKFLOW}' and run['head_branch'] == 'main'
            and run['event'] in REVIEW_EVENTS and (run.get('head_repository') or {}).get('full_name') == REPO)


def candidate_runs(gh, timestamp, run_ids):
    # A run ID locates evidence even after a long approval wait. Verify its workflow before using it.
    checked = set()
    for run_id in run_ids:
        if not re.fullmatch(r'[1-9]\d{0,19}', run_id or '') or run_id in checked:
            continue
        checked.add(run_id)
        result = gh('api', f'repos/{REPO}/actions/runs/{run_id}', check=False)
        if result.returncode == 0:
            run = json.loads(result.stdout)
            if trusted_run(run):
                yield run
    when = datetime.fromisoformat(timestamp.replace('Z', '+00:00'))
    since = (when - timedelta(hours=2)).strftime('%Y-%m-%dT%H:%M:%SZ')
    runs = gh('api', f'repos/{REPO}/actions/workflows/{WORKFLOW}/runs', '--paginate', '--slurp',
              '-X', 'GET', '-f', 'branch=main', '-f', f'created={since}..{timestamp}', '-F', 'per_page=100')
    for page in json.loads(runs.stdout):
        for run in page['workflow_runs']:
            if (str(run['id']) not in checked and trusted_run(run)
                    and (run['status'] != 'completed' or run['updated_at'] >= timestamp)):
                yield run


def publication_evidence(url, timestamp, gh, run_ids=(), *, receipt_only=False):
    # Attribute the exact publication and the reviewed revision to the same run.
    target = re.fullmatch(r'https://github\.com/' + re.escape(REPO) +
                          r'/pull/(\d+)#(?:issuecomment-|pullrequestreview-)\d+', url)
    if not target:
        return None
    recorded_url = re.escape(url)
    receipt = re.compile(r'\S+ INFO \| write_executor \| Function output: (?:PR comment added: ' + recorded_url +
                         r'|Comment added successfully: ' + recorded_url + r' \(created: [0-9T:.+Z-]+\))')
    for run in candidate_runs(gh, timestamp, run_ids):
        jobs = gh('api', f'repos/{REPO}/actions/runs/{run["id"]}/jobs?filter=all', '--paginate', '--slurp')
        run_jobs = [job for batch in json.loads(jobs.stdout) for job in batch['jobs']]
        for job in run_jobs:
            if job['name'] != 'publish' or not job['started_at'] or not job['completed_at']:
                continue
            if job['started_at'] <= timestamp <= job['completed_at']:
                logs = gh('api', '--allow-escape-sequences', f'repos/{REPO}/actions/jobs/{job["id"]}/logs', check=False)
                if logs.returncode == 0 and any(receipt.fullmatch(line) for line in logs.stdout.splitlines()):
                    if receipt_only:
                        return True
                    for setup in run_jobs:
                        if (setup['name'] == 'prepare-review' and setup['conclusion'] == 'success'
                                and setup['run_attempt'] == job['run_attempt']):
                            source = gh('api', '--allow-escape-sequences',
                                        f'repos/{REPO}/actions/jobs/{setup["id"]}/logs', check=False)
                            if source.returncode == 0:
                                return parser_review_head(source.stdout, target[1])
    return None


if __name__ == '__main__':
    url, timestamp, hint = sys.argv[1:]
    print(publication_evidence(url, timestamp, gh, (hint, os.environ.get('GITHUB_RUN_ID'))) or '')
