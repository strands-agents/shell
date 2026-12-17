import json
import os
import re
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import strandly_writer as writer


class WriterTest(unittest.TestCase):
    def request(self, repo, action='pr', source='slack'):
        return dict(
            repo=repo,
            action=action,
            source=source,
            number=3,
            request_id='a' * 64,
            lease='1' * 32,
            requester_login='actual-user',
            origin_number=3 if source == 'github' else 0,
            value='requested comment',
        )

    def test_unauthorized_before_github_call_and_before_publication(self):
        for repo in writer.PREFIX:
            for action in ('pr', 'update', 'edit', 'comment'):
                request = self.request(repo, action)
                prepared = dict(request, record={
                    'branch': writer.PREFIX[repo] + 'a' * 64,
                    'commit': 'c' * 40,
                    'title': 'docs: clarify setup',
                    'body': 'Setup',
                })
                for replies in (
                    [{'status': 'denied'}],
                    [{'status': 'authorized', 'request': prepared}, {'status': 'denied'}],
                ):
                    with (
                        self.subTest(repo=repo, action=action, checks=len(replies)),
                        patch.dict(os.environ, GITHUB_REPOSITORY=repo),
                        patch.object(writer, 'broker', side_effect=replies),
                        patch.object(writer, 'api') as api,
                    ):
                        with self.assertRaises(PermissionError):
                            writer.publish(request)
                        api.assert_not_called()

    def test_authorization_revoked_during_generation_prevents_git_writes(self):
        for repo in writer.PREFIX:
            request = self.request(repo)
            head = 'b' * 40
            plan = {'title': 'docs: clarify setup', 'body': 'Setup', 'files': {'a': 'b'}}
            replies = [{'status': 'authorized', 'request': request}, {'status': 'denied'}]

            def github_read(_, path, payload=None, method=None):
                self.assertIsNone(payload, f'Unexpected mutation at {path}')
                self.assertIn(method, (None, 'GET'))
                return {
                    '/git/ref/heads/main': {'object': {'sha': head}},
                    '/git/commits/' + head: {'tree': {'sha': head}},
                    '/git/trees/' + head + '?recursive=1': {'truncated': False, 'tree': []},
                }[path]

            with (
                self.subTest(repo=repo),
                patch.dict(os.environ, GITHUB_REPOSITORY=repo),
                patch.object(writer, 'generate', return_value=plan) as generate,
                patch.object(writer, 'api', side_effect=github_read),
                patch.object(writer, 'broker', side_effect=replies),
            ):
                with self.assertRaises(PermissionError):
                    writer.publish(request)
                generate.assert_called_once()

    def test_checks_publisher_identity_before_writing_and_caches_only_the_bot_token(self):
        registered_id = 367254566
        for repo in writer.PREFIX:
            for account_id in (12, 41898282, registered_id):
                writer.publisher_token.cache_clear()
                self.addCleanup(writer.publisher_token.cache_clear)
                with self.subTest(repo=repo, account_id=account_id), patch.dict(os.environ, GITHUB_REPOSITORY=repo), patch.object(
                    writer.subprocess, 'run'
                ) as secret, patch.object(writer, 'github_request') as github:
                    secret.return_value.stdout = 'github_pat_test_fixture\n'
                    github.return_value = {'id': account_id}
                    if account_id == registered_id:
                        writer.api(repo, '/pulls', {'draft': True})
                        writer.api(repo, '/pulls/1')
                        self.assertEqual(github.call_count, 3)
                        self.assertEqual(github.call_args_list[1].args, ('github_pat_test_fixture', f'/repos/{repo}/pulls', {'draft': True}, None))
                    else:
                        with self.assertRaisesRegex(RuntimeError, 'publishing account'):
                            writer.api(repo, '/pulls', {'draft': True})
                        self.assertEqual(github.call_count, 1)
                    self.assertEqual(github.call_args_list[0].args, ('github_pat_test_fixture', '/user'))
                    secret.assert_called_once()
                    self.assertIn('strandly-box/github-publisher/' + repo.split('/')[1], secret.call_args.args[0])

    def test_masks_the_token_before_github_receives_it_in_actions(self):
        self.addCleanup(writer.publisher_token.cache_clear)
        writer.publisher_token.cache_clear()
        with (
            patch.dict(os.environ, GITHUB_ACTIONS='true'),
            patch.object(writer.subprocess, 'run') as secret,
            patch('builtins.print') as mask,
            patch.object(writer, 'github_request') as github,
        ):
            secret.return_value.stdout = 'github_pat_test_fixture'

            def verified_user(token, path):
                mask.assert_called_once_with('::add-mask::github_pat_test_fixture', flush=True)
                return {'id': writer.STRANDLY_BOX_ID}

            github.side_effect = verified_user
            writer.publisher_token('strands-agents/box')
            github.assert_called_once_with('github_pat_test_fixture', '/user')

    def test_unavailable_or_invalid_secret_stops_before_github(self):
        repo = 'strands-agents/box'
        writer.publisher_token.cache_clear()
        self.addCleanup(writer.publisher_token.cache_clear)
        with (
            patch.dict(os.environ, GITHUB_REPOSITORY=repo, GITHUB_TOKEN='ambient-token'),
            patch.object(writer.subprocess, 'run') as secret,
            patch.object(writer, 'github_request') as github,
        ):
            secret.side_effect = writer.subprocess.CalledProcessError(1, 'aws')
            with self.assertRaises(writer.subprocess.CalledProcessError):
                writer.api(repo, '/pulls', {'draft': True})
            self.assertIs(secret.call_args.kwargs.get('check'), True)
            github.assert_not_called()

            secret.side_effect = None
            for output in ('\n', 'bad credential\n', 'ghp_classicFixture', 'github_pat_', 'github_pat_x.y', 'github_pat_x\ny'):
                with self.subTest(output=output):
                    github.reset_mock()
                    secret.return_value.stdout = output
                    with self.assertRaises(RuntimeError):
                        writer.api(repo, '/pulls', {'draft': True})
                    github.assert_not_called()

    def test_api_rejects_other_repositories_before_loading_their_credential(self):
        with (
            patch.dict(os.environ, GITHUB_REPOSITORY='strands-agents/box'),
            patch.object(writer, 'publisher_token') as secret,
            patch.object(writer, 'github_request') as github,
        ):
            with self.assertRaises(ValueError):
                writer.api('strands-agents/shell', '/pulls', {'draft': True})
            secret.assert_not_called()
            github.assert_not_called()

    def test_review_gate_checks_the_registered_publisher_id(self):
        gate = Path(__file__).resolve().parents[1] / '.github/workflows/bot-pr-review-gate.yml'
        self.assertIn(f'const isStrandlyBox = pr.user.id === {writer.STRANDLY_BOX_ID};', gate.read_text())

    def test_publisher_and_both_callers_use_read_only_repository_permissions(self):
        workflows = Path(__file__).resolve().parents[1] / '.github' / 'workflows'
        for filename, job in (
            ('strandly-writer.yml', 'publish'),
            ('review-queue.yml', 'strandly-writes'),
            ('strandly-mentions.yml', 'strandly-writes'),
        ):
            with self.subTest(workflow=filename):
                text = (workflows / filename).read_text()
                job_body = re.search(rf'^  {job}:\n((?:    [^\n]*\n|\n)+)', text, re.MULTILINE)
                self.assertIsNotNone(job_body, f'Missing job {job}')
                block = re.search(r'^    permissions:\n((?:      [^\n]+\n)+)', job_body[1], re.MULTILINE)
                self.assertIsNotNone(block, f'Missing permissions on job {job}')
                self.assertCountEqual(
                    [line.strip() for line in block[1].splitlines()],
                    ['contents: read', 'id-token: write'],
                )
                if filename == 'strandly-writer.yml':
                    self.assertNotIn('github.token', job_body[1])
                    self.assertNotIn('GITHUB_TOKEN', job_body[1])
                else:
                    self.assertIn('uses: ./.github/workflows/strandly-writer.yml', job_body[1])

    def test_receipt_replay_recognizes_old_and_new_publishers_by_id(self):
        repo = 'strands-agents/box'
        for account_id in (41898282, writer.STRANDLY_BOX_ID):
            existing = [
                {'user': {'id': 1, 'login': 'strandly-box'}, 'body': 'marker', 'html_url': 'wrong'},
                {'user': {'id': account_id}, 'body': 'marker', 'html_url': 'original'},
            ]
            with self.subTest(account_id=account_id), patch.object(writer, 'api', return_value=existing) as api:
                self.assertEqual(writer.comment(repo, 7, 'receipt', 'marker'), 'original')
                api.assert_called_once()

    def test_title_types_match_the_repository_title_check(self):
        workflow = Path(__file__).resolve().parents[1] / '.github/workflows/pr-title.yml'
        blocks = re.findall(r'^( +)types: \|\n((?:\1 +\S[^\n]*\n)+)', workflow.read_text(), re.MULTILINE)
        self.assertEqual(len(blocks), 1)
        self.assertCountEqual(blocks[0][1].split(), writer.PR_TITLE_TYPES)

    def test_wrong_repo_cannot_make_a_write(self):
        with patch.dict(os.environ, GITHUB_REPOSITORY='strands-agents/box'), patch.object(
            writer, 'broker'
        ) as broker, patch.object(writer, 'api') as api:
            with self.assertRaises(ValueError):
                writer.publish(self.request('strands-agents/shell'))
            broker.assert_not_called()
            api.assert_not_called()

    def test_update_of_human_or_fork_branch_is_rejected(self):
        for repo in writer.PREFIX:
            for login, owner, branch, base in [
                ('maintainer', repo, writer.PREFIX[repo] + 'a' * 64, 'main'),
                ('strandly-box', 'contributor/fork', writer.PREFIX[repo] + 'a' * 64, 'main'),
                ('strandly-box', repo, 'main', 'main'),
                ('strandly-box', repo, writer.PREFIX[repo] + 'a' * 64, 'other'),
            ]:
                pr = {
                    'state': 'open',
                    'base': {'ref': base},
                    'head': {'repo': {'full_name': owner}, 'ref': branch},
                    'user': {'id': writer.STRANDLY_BOX_ID if login == 'strandly-box' else 1},
                }
                with self.subTest(repo=repo, login=login, branch=branch, owner=owner), patch.object(
                    writer, 'api', return_value=pr
                ) as api, self.assertRaisesRegex(ValueError, 'Strandly-Box branch'):
                    writer.target_pr(repo, 3, True)
                self.assertEqual(api.call_count, 1)

    def test_plan_cannot_change_workflows_or_escape_repository(self):
        for path in [
            '.github/workflows/ci.yml',
            '../private',
            '/a',
            'a/../b',
            'a//b',
            'CODEOWNERS',
            '.git/config',
            'a\\b',
        ]:
            with self.subTest(path=path), self.assertRaises(ValueError):
                writer.valid_plan(
                    dict(title='docs: explain changes', body='A change', files={path: 'contents'}),
                    'pr',
                )
        writer.valid_plan(
            dict(title='docs: explain changes', body='A change', files={'docs/example.md': 'text'}),
            'pr',
        )

    def test_create_and_retry_reply_to_origin(self):
        for repo in writer.PREFIX:
            for source in ['slack', 'github']:
                with self.subTest(repo=repo, source=source):
                    r = self.request(repo, source=source)
                    url = f'https://github.com/{repo}/pull/8'
                    branch = writer.PREFIX[repo] + r['request_id']
                    state = {'head': None, 'prs': [], 'comments': [], 'results': []}

                    def api(_, path, payload=None, method=None):
                        if path.startswith('/git/ref/heads/'):
                            if path.endswith('/main'):
                                return {'object': {'sha': 'b' * 40}}
                            if state['head']:
                                return {'object': {'sha': state['head']}}
                            raise writer.HTTPError('url', 404, 'no branch', {}, None)
                        if path == '/git/refs':
                            self.assertEqual(payload['ref'], 'refs/heads/' + branch)
                            self.assertIsNone(state['head'])
                            state['head'] = payload['sha']
                            return {}
                        if path.startswith('/pulls?'):
                            return state['prs']
                        if path == '/pulls':
                            self.assertEqual(payload['base'], 'main')
                            self.assertIs(payload['draft'], True)
                            self.assertIn('Requested by @actual-user via', payload['body'])
                            self.assertIn('Prepared by Strandly-Box', payload['body'])
                            self.assertFalse(state['prs'])
                            state['prs'].append(
                                dict(
                                    html_url=url,
                                    user={'id': writer.STRANDLY_BOX_ID},
                                    head={'repo': {'full_name': repo}},
                                )
                            )
                            return state['prs'][0]
                        if path.startswith('/issues/3/comments?'):
                            return state['comments']
                        if path == '/issues/3/comments':
                            self.assertFalse(state['comments'])
                            self.assertIn(url, payload['body'])
                            state['comments'].append(
                                dict(
                                    body=payload['body'],
                                    user={'id': writer.STRANDLY_BOX_ID},
                                    html_url='reply',
                                )
                            )
                            return state['comments'][0]
                        raise AssertionError(path)

                    def broker(op, **fields):
                        if op == 'authorize':
                            return dict(status='authorized', request=r)
                        if op == 'record':
                            r['record'] = fields['record']
                            return {'record': r['record']}
                        if op == 'finish':
                            state['results'].append(fields['url'])
                            return {'status': 'pending'}
                        if op == 'delivered':
                            return {'status': 'done'}
                        raise AssertionError(op)

                    with (
                        patch.dict(os.environ, GITHUB_REPOSITORY=repo),
                        patch.object(writer, 'api', api),
                        patch.object(writer, 'broker', broker),
                        patch.object(
                            writer,
                            'generate',
                            return_value={
                                'title': 'docs: explain changes',
                                'body': 'Details',
                                'files': {'a': 'b'},
                            },
                        ) as prep,
                        patch.object(writer, 'make_commit', return_value='c' * 40),
                    ):
                        writer.publish(r)
                        for account_id in (writer.STRANDLY_BOX_ID, 41898282):
                            state['prs'][0]['user']['id'] = account_id
                            writer.publish(r)
                    self.assertEqual(state['results'], [url, url, url])
                    self.assertEqual(len(state['comments']), int(source == 'github'))
                    prep.assert_called_once()

    def test_runtime_reads_the_final_answer_after_tool_narration(self):
        plan = {'body': 'Here is the answer.'}
        result = {
            'status': 'completed',
            'result': 'Checking files ...\n' + json.dumps(plan),
            'lastTurnResult': json.dumps(plan),
        }
        with patch.object(
            writer, 'broker', side_effect=[{'status': 'accepted', 'taskId': 't'}, result]
        ):
            self.assertEqual(writer.generate({'action': 'comment'}, 'a' * 40, {}), plan)

    def test_enqueue_results_never_claim_or_write(self):
        with TemporaryDirectory() as tmp:
            path, output = Path(tmp) / 'event', Path(tmp) / 'output'
            path.write_text('{}')
            for status, expected in [
                ('queued', 'yes'),
                ('duplicate', 'no'),
                ('unauthorized', 'no'),
                ('ignored', 'no'),
            ]:
                for repo in writer.PREFIX:
                    output.write_text('')
                    with (
                        self.subTest(repo=repo, status=status),
                        patch.dict(
                            os.environ,
                            GITHUB_REPOSITORY=repo,
                            GITHUB_REF='refs/heads/main',
                            GITHUB_EVENT_NAME='issue_comment',
                            GITHUB_EVENT_PATH=str(path),
                            GITHUB_OUTPUT=str(output),
                        ),
                        patch.object(writer, 'broker', return_value={'status': status}) as broker,
                        patch.object(writer, 'api') as api,
                    ):
                        writer.main(enqueue_only=True)
                        broker.assert_called_once_with('github', event={})
                        api.assert_not_called()
                        self.assertEqual(output.read_text(), f'queued={expected}\n')

    def test_edit_update_and_comment(self):
        for repo in writer.PREFIX:
            for action, source, account_id in [
                ('edit', 'github', writer.STRANDLY_BOX_ID),
                ('edit', 'github', 41898282),
                ('edit', 'slack', 1),
                ('update', 'github', writer.STRANDLY_BOX_ID),
                ('update', 'github', 41898282),
                ('comment', 'github', 1),
                ('comment', 'slack', 1),
            ]:
                r = self.request(repo, action, source=source)
                branch = writer.PREFIX[repo] + 'a' * 64
                url = f'https://github.com/{repo}/pull/3'
                new = '2' * 40
                old = '1' * 40
                pr = {
                    'title': 'Original title',
                    'body': 'Requested by @original via Slack. Prepared by Strandly-Box.',
                    'state': 'open',
                    'base': {'ref': 'main'},
                    'head': {'repo': {'full_name': repo}, 'ref': branch, 'sha': old},
                    'user': {'id': account_id},
                    'html_url': url,
                }
                human_pr = action == 'edit' and source == 'slack'
                if human_pr:
                    pr['user'] = {'login': 'outside-contributor'}
                    pr['body'] = 'Original description by the contributor'
                    pr['head'].update(repo={'full_name': 'outside-contributor/fork'}, ref='topic')
                pr.update(draft=False, node_id='pr-node')
                writes = []

                def api(_, path, payload=None, method=None):
                    if payload is not None:
                        writes.append((path, payload))
                    if path == '/graphql':
                        self.assertEqual(payload['variables'], {'id': 'pr-node'})
                        self.assertIn('convertPullRequestToDraft', payload['query'])
                        return {
                            'data': {
                                'convertPullRequestToDraft': {'pullRequest': {'isDraft': True}}
                            }
                        }
                    if path == '/pulls/3':
                        if payload is not None:
                            self.assertEqual(method, 'PATCH')
                        return pr
                    if path.startswith('/git/ref/heads/'):
                        return {'object': {'sha': old}}
                    if path.startswith('/git/refs/heads/'):
                        self.assertEqual(method, 'PATCH')
                        return {}
                    if path.startswith('/issues/3/comments?'):
                        return []
                    if path == '/issues/3/comments':
                        return {'html_url': url + '#issuecomment-45'}
                    raise AssertionError(path)

                def broker(op, **args):
                    if op == 'authorize':
                        return dict(status='authorized', request=r)
                    if op == 'record':
                        return {'record': args['record']}
                    if op in ('finish', 'delivered'):
                        return {'status': 'done'}
                    raise AssertionError(op)

                plan = {
                    'title': 'docs: clarify the tests',
                    'body': 'Verified answer',
                    'files': {'a': 'b'} if action == 'update' else {},
                }
                with self.subTest(repo=repo, action=action, source=source, account_id=account_id), patch.dict(
                    os.environ, GITHUB_REPOSITORY=repo
                ), patch.object(writer, 'broker', broker), patch.object(
                    writer, 'api', api
                ), patch.object(
                    writer, 'generate', return_value=plan
                ) as generated, patch.object(
                    writer, 'make_commit', return_value=new
                ):
                    writer.publish(r)
                generated.assert_called_once()
                if action == 'edit':
                    self.assertEqual(writes[0][1]['title'], 'docs: clarify the tests')
                    if human_pr:
                        self.assertEqual(len(writes), 1)
                        self.assertEqual(writes[0][0], '/pulls/3')
                        self.assertIn(
                            'Edit requested by @actual-user via Slack. Prepared by Strandly-Box.',
                            writes[0][1]['body'],
                        )
                        self.assertNotIn(
                            'Original description by the contributor', writes[0][1]['body']
                        )
                    else:
                        self.assertIn('@original', writes[0][1]['body'])
                    self.assertIn('@actual-user', writes[0][1]['body'])
                if action == 'update':
                    self.assertEqual(
                        writes[1], ('/git/refs/heads/' + branch, {'sha': new, 'force': False})
                    )
                if action == 'comment':
                    self.assertEqual(len(writes), 1)
                    channel = 'Slack' if source == 'slack' else 'GitHub'
                    self.assertIn(f'via {channel}. Prepared by Strandly-Box.', writes[0][1]['body'])
                    self.assertIn('Verified answer', writes[0][1]['body'])
                    self.assertNotIn('requested comment', writes[0][1]['body'])

    def test_edit_checks_changed_title_before_publication_even_on_retry(self):
        repo = 'strands-agents/box'
        old_title = 'Original title'
        for title, allowed in [
            ('Explain the tests', False),
            ('feature: explain tests', False),
            ('docs: Explain tests', False),
            ('docs: x', False),
            ('docs(cli)!: explain tests', True),
            (old_title, True),
        ]:
            request = self.request(repo, action='edit')
            request['record'] = dict(
                title=title, body='Updated', previous_title=old_title, previous_body='Old'
            )
            with self.subTest(title=title), patch.dict(
                os.environ, GITHUB_REPOSITORY=repo
            ), patch.object(writer, 'authorized', return_value=request), patch.object(
                writer, 'target_pr', return_value={'title': old_title, 'body': 'Old'}
            ), patch.object(
                writer,
                'api',
                return_value={'html_url': 'https://github.com/strands-agents/box/pull/3'},
            ) as api, patch.object(
                writer, 'broker'
            ):
                if allowed:
                    writer.publish(request)
                    api.assert_called_once_with(
                        repo, '/pulls/3', {'title': title, 'body': 'Updated'}, 'PATCH'
                    )
                else:
                    with self.assertRaisesRegex(ValueError, 'Invalid pull request title'):
                        writer.publish(request)
                    api.assert_not_called()

    def test_commit_uses_checked_tree_modes_and_a_single_parent(self):
        repo = 'strands-agents/box'
        calls = []

        def api(_, path, payload=None):
            calls.append((path, payload))
            return {
                '/git/commits/base': {'tree': {'sha': 'tree'}},
                '/git/trees/tree?recursive=1': {
                    'truncated': False,
                    'tree': [{'path': 'existing', 'type': 'blob', 'mode': '100755'}],
                },
                '/git/trees': {'sha': 'newtree'},
                '/git/commits': {'sha': 'commit'},
            }[path]

        with patch.object(writer, 'api', api):
            self.assertEqual(
                writer.make_commit(repo, 'base', {'existing': 'new content'}, 'message'), 'commit'
            )
        self.assertEqual(
            calls[2][1]['tree'][0],
            {'path': 'existing', 'type': 'blob', 'mode': '100755', 'content': 'new content'},
        )
        self.assertEqual(calls[3][1], {'message': 'message', 'parents': ['base'], 'tree': 'newtree'})

    def test_dispatch_forwards_originating_event_and_rejects_other_branches(self):
        repo = 'strands-agents/shell'
        with TemporaryDirectory() as tmp:
            path, output = Path(tmp) / 'event', Path(tmp) / 'output'
            for name, action in [('issues', 'opened'), ('issue_comment', 'created')]:
                event = {
                    'sender': {'id': 28, 'type': 'User'},
                    'action': action,
                    'repository': {'full_name': repo},
                    'issue': {
                        'id': 7,
                        'number': 2,
                        'body': '@Strandly-Box update README',
                        'user': {'id': 28},
                    },
                }
                if name == 'issue_comment':
                    event.update(
                        comment={
                            'id': 9,
                            'user': {'id': 28},
                            'body': '@Strandly-Box explain the change',
                        }
                    )
                    event['issue']['pull_request'] = {}
                path.write_text(json.dumps(event))
                with (
                    patch.dict(
                        os.environ,
                        GITHUB_REPOSITORY=repo,
                        GITHUB_EVENT_NAME=name,
                        GITHUB_REF='refs/heads/main',
                        GITHUB_EVENT_PATH=str(path),
                        GITHUB_OUTPUT=str(output),
                    ),
                    patch.object(writer, 'broker', return_value={'status': 'queued'}) as broker,
                ):
                    writer.main(enqueue_only=True)
                    broker.assert_called_once_with('github', event=event)
                with patch.dict(
                    os.environ, GITHUB_REPOSITORY=repo, GITHUB_REF='refs/heads/topic'
                ), patch.object(writer, 'broker') as broker, self.assertRaisesRegex(
                    ValueError, 'default branch'
                ):
                    writer.main(enqueue_only=True)
                broker.assert_not_called()

    def test_enqueue_rejects_other_events_and_untrusted_repositories(self):
        for repo, event, error in [
            ('strands-agents/shell', 'schedule', 'GitHub issue or comment'),
            ('someone/box', 'issues', 'trusted default branch'),
        ]:
            with (
                self.subTest(repo=repo, event=event),
                patch.dict(
                    os.environ,
                    GITHUB_REPOSITORY=repo,
                    GITHUB_REF='refs/heads/main',
                    GITHUB_EVENT_NAME=event,
                ),
                patch.object(writer, 'broker') as broker,
            ):
                with self.assertRaisesRegex(ValueError, error):
                    writer.main(enqueue_only=True)
                broker.assert_not_called()

    def test_receipt_recovery_and_failed_generation_through_main(self):
        repo = 'strands-agents/box'
        r = self.request(repo, action='comment', source='github')
        msg = 'Strandly-Box could not finish the proposal. Send a new mention to retry.'
        for recover in (False, True):
            req = dict(r)
            ops = []
            if recover:
                req['receipt'] = {'message': msg, 'error': True}

            def broker(op, **arg):
                ops.append(op)
                if op == 'claim':
                    return (
                        {'status': 'authorized', 'request': req}
                        if ops.count('claim') == 1
                        else {'status': 'empty'}
                    )
                if op == 'authorize':
                    return {'status': 'authorized', 'request': req}
                if op == 'prepare':
                    return {'status': 'accepted', 'taskId': 't'}
                if op == 'poll':
                    return {'status': 'failed'}
                if op == 'failed':
                    self.assertEqual(arg['reason'], msg)
                    return {'status': 'pending', 'receipt': {'error': True, 'message': msg}}
                if op == 'delivered':
                    return {'status': 'done'}
                raise AssertionError(op)

            with patch.dict(
                os.environ,
                GITHUB_REPOSITORY=repo,
                GITHUB_REF='refs/heads/main',
                GITHUB_EVENT_NAME='schedule',
            ), patch.object(writer, 'broker', broker), patch.object(
                writer, 'target_pr', return_value={'head': {'sha': 'b' * 40}}
            ), patch.object(
                writer, 'comment'
            ) as comment:
                writer.main()
                self.assertEqual(comment.call_args.args[:3], (repo, 3, msg))
            self.assertEqual(
                ops,
                (
                    ['claim', 'delivered']
                    if recover
                    else ['claim', 'authorize', 'prepare', 'poll', 'failed', 'delivered']
                ),
            )

    def test_proposal_deadline_delivers_retry_receipt_and_claims_once(self):
        repo = 'strands-agents/shell'
        r = self.request(repo, action='comment', source='github')
        ops = []
        clock = [100.0]

        def advance(seconds):
            clock[0] += seconds

        def broker(op, **fields):
            ops.append(op)
            if op in ('claim', 'authorize'):
                return {'status': 'authorized', 'request': r}
            if op == 'prepare':
                self.assertEqual(fields['call_timeout'], 8)
                advance(3)
                return {'status': 'accepted', 'taskId': 'task'}
            if op == 'poll':
                self.assertEqual(fields['call_timeout'], 5)
                advance(4)
                return {'status': 'running'}
            if op == 'failed':
                self.assertEqual(fields['reason'], writer.MODEL_TIMEOUT_MESSAGE)
                return {
                    'status': 'pending',
                    'receipt': {'error': True, 'message': fields['reason']},
                }
            if op == 'delivered':
                return {'status': 'done'}
            raise AssertionError(op)

        with (
            patch.dict(
                os.environ,
                GITHUB_REPOSITORY=repo,
                GITHUB_REF='refs/heads/main',
                GITHUB_EVENT_NAME='issue_comment',
            ),
            patch.object(writer, 'broker', broker),
            patch.object(writer, 'target_pr', return_value={'head': {'sha': 'b' * 40}}),
            patch.object(writer, 'MODEL_BUDGET_SECONDS', 8),
            patch.object(writer.time, 'monotonic', side_effect=lambda: clock[0]),
            patch.object(writer.time, 'sleep', side_effect=advance),
            patch.object(writer, 'comment') as comment,
        ):
            writer.main()
        self.assertEqual(clock[0], 108)
        self.assertEqual(ops, ['claim', 'authorize', 'prepare', 'poll', 'failed', 'delivered'])
        self.assertEqual(comment.call_args.args[:3], (repo, 3, writer.MODEL_TIMEOUT_MESSAGE))

    def test_transient_broker_failure_leaves_request_available_for_retry(self):
        repo = 'strands-agents/shell'
        r = self.request(repo, action='comment')
        with (
            patch.dict(os.environ, GITHUB_REPOSITORY=repo, GITHUB_REF='refs/heads/main'),
            patch.object(
                writer,
                'broker',
                side_effect=[
                    {'status': 'authorized', 'request': r},
                    {'status': 'authorized', 'request': r},
                    {'status': 'accepted', 'taskId': 'task'},
                    RuntimeError('temporary service failure'),
                ],
            ) as broker,
            patch.object(writer, 'target_pr', return_value={'head': {'sha': 'a' * 40}}),
            patch.object(writer, 'api') as api,
            self.assertRaisesRegex(RuntimeError, 'temporary service failure'),
        ):
            writer.main()
        self.assertEqual(
            [call.args[0] for call in broker.call_args_list],
            ['claim', 'authorize', 'prepare', 'poll'],
        )
        api.assert_not_called()

    def test_new_pr_rejects_invalid_title_before_writing_or_replaying_a_branch(self):
        for repo in writer.PREFIX:
            for replay in (False, True):
                request = self.request(repo)
                plan = dict(title='Fix the title', body='Details', files={'README': 'text'})
                if replay:
                    request['record'] = dict(
                        title=plan['title'],
                        branch=writer.PREFIX[repo] + request['request_id'],
                        commit='b' * 40,
                    )

                def broker(op, **fields):
                    if op == 'authorize':
                        return {'status': 'authorized', 'request': request}
                    if op == 'prepare':
                        return {'status': 'accepted', 'taskId': 'test-task'}
                    if op == 'poll':
                        return {'status': 'completed', 'result': json.dumps(plan)}
                    raise AssertionError(op)

                with (
                    self.subTest(repo=repo, replay=replay),
                    patch.dict(os.environ, GITHUB_REPOSITORY=repo),
                    patch.object(writer, 'broker', broker),
                    patch.object(writer, 'get_ref', return_value='a' * 40),
                    patch.object(writer, 'api') as api,
                ):
                    with self.assertRaisesRegex(ValueError, 'Invalid pull request title'):
                        writer.publish(request)
                    api.assert_not_called()

    def test_invalid_runtime_plan_and_git_file_mode_cannot_publish(self):
        repo = 'strands-agents/box'
        plan = {
            'title': 'docs: explain changes',
            'body': 'Details',
            'files': {'.github/workflows/ci.yml': 'test'},
        }
        with patch.object(
            writer,
            'broker',
            side_effect=[
                {'status': 'accepted', 'taskId': 't'},
                {'status': 'completed', 'lastTurnResult': json.dumps(plan)},
            ],
        ), self.assertRaisesRegex(ValueError, 'Unsupported file'):
            writer.generate({'action': 'pr'}, 'a' * 40, {})
        responses = [
            {'tree': {'sha': 'old'}},
            {'truncated': False, 'tree': [{'path': 'link', 'type': 'blob', 'mode': '120000'}]},
        ]
        with patch.object(writer, 'api', side_effect=responses) as api, self.assertRaisesRegex(
            ValueError, 'Git tree entry'
        ):
            writer.make_commit(repo, 'a' * 40, {'link': 'text'}, 'message')
        self.assertEqual(api.call_count, 2)
