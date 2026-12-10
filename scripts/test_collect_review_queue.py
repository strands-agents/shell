"""Check that a snapshot only reports revisions that still need review."""

import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from review_readiness import review_evidence, strandly_evidence
import collect_review_queue as queue
from review_publication import WORKFLOW, candidate_runs, parser_review_head, publication_evidence


class ReviewQueueTests(unittest.TestCase):
    def approval_review(self, login, when='2026-12-09T13:00:00Z', state='APPROVED', kind='User'):
        return {'state': state, 'submittedAt': when, 'author': {'login': login, '__typename': kind}}

    def connection(self, nodes, next_cursor=None):
        return {'nodes': nodes, 'pageInfo': {'hasNextPage': next_cursor is not None, 'endCursor': next_cursor}}

    def approval_pr(self, number, reviews, **changes):
        return dict({'id': 'PR_id', 'number': number, 'author': {'login': 'author'}, 'state': 'OPEN',
                     'updatedAt': '2026-12-09T14:59:00Z', 'mergedAt': None, 'reviewDecision': 'APPROVED',
                     'reviews': self.connection(reviews)}, **changes)

    def github_page(self, data):
        return subprocess.CompletedProcess('gh', 0, json.dumps({'data': data}), '')

    def test_report_credits_use_latest_human_writer_opinions_across_pages(self):
        review = self.approval_review
        pr = self.approval_pr
        start = queue.epoch('2026-12-09T13:00:00Z')
        opinions = [review('ada'), review('author'), review('strandly-the-agent'), review('strandly-box'),
                    review('old', '2026-12-09T12:59:59Z'), review('bot', kind='Bot'),
                    review('comment', state='COMMENTED'), review('former', state='DISMISSED')]
        first = pr(1, [])
        first['reviews'] = self.connection(opinions, 'opinions-2')
        blocked = [pr(2, [review('lee')], reviewDecision='REVIEW_REQUIRED'),
                   pr(3, [review('lee')], reviewDecision='CHANGES_REQUESTED'),
                   pr(4, [review('lee'), review('lin', state='CHANGES_REQUESTED')])]
        merge_time = '2026-12-09T14:00:00Z'
        merged = pr(5, [review('lin', merge_time), review('late', '2026-12-09T14:00:01Z')],
                    state='MERGED', mergedAt=merge_time)
        pages = [dict(repository={'pullRequests': self.connection([first], 'prs-2')}),
                 dict(node={'page': self.connection([review('second')])}),
                 dict(repository={'pullRequests': self.connection(blocked, 'prs-3')}),
                 dict(repository={'pullRequests': self.connection([merged, pr(6, [], updatedAt='2026-12-09T12:59:59Z')], 'unused')})]
        with patch.object(queue, 'gh', side_effect=[self.github_page(page) for page in pages]) as gh:
            result = queue.report_approvals(start + 7200)
        self.assertEqual(result, {'1': {'merged': False, 'reviewers': {'ada': start, 'second': start}},
                                  '5': {'merged': True, 'reviewers': {'lin': start + 3600}}})
        first_request, opinions_request, second_request, third_request = [call.args for call in gh.call_args_list]
        query = next(arg for arg in first_request if arg.startswith('query='))
        self.assertIn('states:[OPEN,MERGED]', query)
        self.assertIn('field:UPDATED_AT,direction:DESC', query)
        self.assertIn('latestOpinionatedReviews(first:100,writersOnly:true)', query)
        self.assertIn('latestOpinionatedReviews(first:100,writersOnly:true,after:$cursor)', ' '.join(opinions_request))
        self.assertIn('cursor=opinions-2', opinions_request)
        self.assertIn('after=prs-2', second_request)
        self.assertIn('after=prs-3', third_request)

    def test_summer_report_starts_at_five_pacific_and_spans_midnight(self):
        for observed in ('2026-07-02T12:00:00Z', '2026-07-03T11:59:59Z'):
            first = '2026-07-02T12:00:00Z'
            pr = self.approval_pr(8, [self.approval_review('ada', first),
                                      self.approval_review('earlier', '2026-07-02T11:59:59Z')], updatedAt=first)
            page = self.github_page(dict(repository={'pullRequests': self.connection([pr])}))
            with self.subTest(observed=observed), patch.object(queue, 'gh', return_value=page):
                self.assertEqual(queue.report_approvals(queue.epoch(observed)),
                                 {'8': {'merged': False, 'reviewers': {'ada': queue.epoch(first)}}})

    def test_changes_after_observation_require_a_new_snapshot(self):
        after = '2026-12-09T15:00:01Z'
        review = self.approval_review('ada')
        for pr in (self.approval_pr(1, [review], state='MERGED', mergedAt=after),
                   self.approval_pr(1, [self.approval_review('ada', after)]),
                   self.approval_pr(1, [], updatedAt=after, reviewDecision='CHANGES_REQUESTED')):
            page = self.github_page(dict(repository={'pullRequests': self.connection([pr])}))
            with self.subTest(pr=pr), patch.object(queue, 'gh', return_value=page), self.assertRaises(queue.SnapshotChanged):
                queue.report_approvals(queue.epoch('2026-12-09T15:00:00Z'))

    def test_collector_writes_credit_after_retry_and_checks_preview(self):
        evidence = {'8': {'merged': False, 'reviewers': {'ada': 11}}}
        base = dict(repository=queue.REPO, rows=[], open_numbers=[8], blocked_numbers=[8], waiting=[])
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / 'snapshot.json'
            with patch('sys.argv', ['collector', str(output)]), patch('builtins.print'), \
                    patch.object(queue, 'collect', side_effect=[dict(base, observed=10), dict(base, observed=11)]), \
                    patch.object(queue, 'report_approvals', side_effect=[queue.SnapshotChanged(), evidence]) as fetch:
                queue.main()
            self.assertEqual([call.args for call in fetch.call_args_list], [(10,), (11,)])
            snapshot = json.loads(output.read_text())
            self.assertEqual(snapshot, dict(base, approvals=evidence, observed=11, preview=True))
            queue.verify_preview(snapshot, dict(base, approvals=evidence))
            for mismatch in (base, dict(base, approvals={}), dict(base, approvals={'8': dict(merged=True, reviewers={'ada': 11})})):
                with self.subTest(mismatch=mismatch), self.assertRaisesRegex(ValueError, 'reviewer credit'):
                    queue.verify_preview(snapshot, mismatch)
            queue.verify_preview(base, base)

    def test_only_the_trusted_review_workflow_can_supply_a_run_by_id(self):
        when = '2026-12-02T18:55:39Z'
        run = dict(id=9, path=f'.github/workflows/{WORKFLOW}', head_branch='main',
                   event='workflow_dispatch', head_repository={'full_name': queue.REPO})
        def response(body):
            return subprocess.CompletedProcess('gh', 0, json.dumps(body), '')
        for change in ({}, {'path': '.github/workflows/other.yml'}, {'head_branch': 'other'},
                       {'event': 'pull_request'}, {'head_repository': {'full_name': 'fork/project'}}):
            with patch.object(queue, 'gh', side_effect=[response(dict(run, **change)), response([{'workflow_runs': []}])]) as api:
                self.assertEqual(list(candidate_runs(api, when, ('9', '9'))), [] if change else [run])
                self.assertIn(f'repos/{queue.REPO}/actions/runs/9', api.call_args_list[0].args)

    def test_only_an_explicit_current_strandly_approval_clears_the_gate(self):
        head = 'e3cab9c' + '7' * 33
        comment = {'author': {'login': 'github-actions', '__typename': 'Bot'},
                   'body': '**Assessment**: Approve (re-review at `e3cab9c`).'}
        self.assertEqual(strandly_evidence([comment], head, lambda event: event is comment)[0], '')
        self.assertTrue(strandly_evidence([comment], head)[0])
        for text in ('Approve', 'Approve-leaning', 'Approve if fixed', 'Comment'):
            body = '**Assessment**: ' + text
            self.assertTrue(strandly_evidence([comment, dict(comment, body=body)], head, lambda event: True)[0])
        self.assertTrue(strandly_evidence([comment], 'f' * 40)[0])
        self.assertTrue(strandly_evidence([dict(comment, author={'login': 'contributor'})], head)[0])
        self.assertTrue(strandly_evidence([dict(comment, author={'login': 'github-actions', '__typename': 'User'})], head)[0])

    def test_an_approval_clears_the_gate_however_it_cites_the_current_commit(self):
        # Sign-off lines the reviewer posted on Shell pull requests, as an issue
        # comment (no attested commit) and as a formal review of the head commit.
        head = 'd4006626609f12509da4e093ca78dfc27123138e'
        comment = {'author': {'login': 'github-actions', '__typename': 'Bot'}}
        review = {'author': {'login': 'strandly-the-agent'}, 'state': 'APPROVED', 'commit': {'oid': head}}
        expected = {
            'Approve (reviewed head `d400662`)': ('', ''),
            'Approve (head `d400662`, unchanged)': ('', ''),
            'Approve (reviewed at `d400662`)': ('', ''),
            'Approve (head sha: d400662)': ('', ''),
            'Approve': ('Waiting for Strandly on this commit', ''),
            'Approve (reviewed head `7965393`)': ('Waiting for Strandly on this commit',) * 2,
            'Approve (one policy question for maintainers, not blocking on code)': ('Waiting for Strandly clearance',) * 2,
            'Approve (once CI passes)': ('Waiting for Strandly clearance',) * 2,
            'Approve (head `d400662`, was `7965393`)': ('Waiting for Strandly clearance',) * 2,
            'Comment': ('Waiting for Strandly clearance',) * 2,
        }
        for heading, (as_comment, as_review) in expected.items():
            body = f'**Assessment**: {heading}\n\nSummary.'
            with self.subTest(heading=heading, event='comment'):
                self.assertEqual(strandly_evidence([dict(comment, body=body)], head, lambda event: True)[0], as_comment)
            with self.subTest(heading=heading, event='review'):
                self.assertEqual(strandly_evidence([dict(review, body=body)], head)[0], as_review)
        with self.subTest(heading='Request Changes (reviewed head `d400662`)'):
            body = '**Assessment**: Request Changes (reviewed head `d400662`)'
            self.assertEqual(strandly_evidence([dict(comment, body=body)], head, lambda event: True)[0],
                             'Waiting for Strandly clearance')

    def test_only_unresolved_explicit_human_blockers_hold_an_approved_revision(self):
        event = {'author': {'login': 'strandly-the-agent'}, 'state': 'APPROVED', 'commit': {'oid': 'current'}}
        comment = {'author': {'login': 'alice', '__typename': 'User'}, 'body': '**Blocking:** please fix'}
        thread = {'isResolved': False, 'comments': {'nodes': [comment], 'pageInfo': {'hasNextPage': False}}}
        history = {'headRefOid': 'current', 'assessments': {'nodes': [event]},
                   'reviewThreads': {'nodes': [thread], 'pageInfo': {'hasNextPage': False}}}
        self.assertEqual(review_evidence(history)[0], 'Human marked a discussion blocking')
        thread['isResolved'] = True
        self.assertEqual(review_evidence(history)[0], '')
        thread['isResolved'] = False
        comment['body'] = 'Non-blocking: please consider this'
        self.assertEqual(review_evidence(history)[0], '')

    def test_collect_reports_only_current_mergeable_pull_requests_with_passing_checks(self):
        prs = {n: dict(number=n, headRefOid="head", baseRefName="main", isDraft=False,
                       mergeable="MERGEABLE", reviewDecision="REVIEW_REQUIRED") for n in range(1, 12)}
        prs[6]["isDraft"] = True
        prs[7]["mergeable"] = "CONFLICTING"
        prs[8]["reviewDecision"] = "CHANGES_REQUESTED"
        prs[9]["mergeable"] = "UNKNOWN"
        for number in (2, 6, 7, 10, 11):
            prs[number]["reviewDecision"] = None
            prs[number]["latestOpinionatedReviews"] = {"nodes": [], "pageInfo": {"hasNextPage": False}}
        histories = []

        def respond(*args, **kwargs):
            if "--paginate" in args:
                nodes = list(prs.values())
                value = [{"data": {"repository": {"pullRequests": {"nodes": page}}}}
                         for page in (nodes[:5], nodes[5:])]
            elif args[:2] == ("pr", "checks"):
                self.assertIn("--required", args)
                n = int(args[2])
                bucket = {2: "fail", 3: "pending"}.get(n, "pass")
                value = [{"name": name, "completedAt": None if n == 5 else "time", "bucket": bucket}
                         for name in ("CI Gate", "build")]
                if n == 10:
                    value = []
            else:
                n = int(args[-1].split("=")[1])
                histories.append(n)
                history = dict(prs[n], headRefOid="stale" if n == 4 else "head")
                history['assessments'] = {'nodes': [{'state': 'APPROVED', 'author': {'login': 'strandly-the-agent'}, 'commit': {'oid': 'head'}}]}
                history['reviewThreads'] = {'nodes': [], 'pageInfo': {'hasNextPage': False}}
                value = {"data": {"repository": {"pullRequest": history}}}
            return subprocess.CompletedProcess("gh", 0, json.dumps(value), "")

        with patch.object(queue, "gh", side_effect=respond), patch.object(queue.time, "sleep") as retry:
            snapshot = queue.collect()
        retry.assert_called_once()
        self.assertEqual(snapshot["rows"], [
            {"history": prs[n], "checks": [["CI Gate", "time"], ["build", "time"]]} for n in (1, 11)
        ])
        self.assertEqual(snapshot["open_numbers"], list(prs))
        self.assertEqual(snapshot["blocked_numbers"], [2, 3, 6, 7, 8])
        waiting = {row["number"]: row["reason"] for row in snapshot["waiting"]}
        self.assertEqual(waiting[6], "Draft")
        self.assertEqual(waiting[7], "Merge conflict")
        self.assertEqual(waiting[2], "Required checks failed or skipped")
        self.assertEqual(len(snapshot['waiting']), len(waiting))
        self.assertEqual(set(waiting), set(prs) - {1, 11})
        self.assertCountEqual(histories, [1, 4, 9, 11, 1, 11])

    def test_missing_overall_decision_uses_latest_writer_reviews_on_both_scans(self):
        def opinions(states, next_cursor=None):
            return {"nodes": [{"state": state} for state in states],
                    "pageInfo": {"hasNextPage": bool(next_cursor), "endCursor": next_cursor}}

        def pr(number, states, *, decision=None, next_cursor=None):
            return dict(number=number, headRefOid="head", baseRefName="main", isDraft=False, mergeable="MERGEABLE",
                        reviewDecision=decision, latestOpinionatedReviews=opinions(states, next_cursor))

        before = [pr(1, ["APPROVED"]), pr(2, ["CHANGES_REQUESTED"]), pr(3, ["DISMISSED", "COMMENTED"]),
                  pr(4, ["APPROVED"], decision="REVIEW_REQUIRED"), pr(5, []),
                  pr(6, ["DISMISSED"], next_cursor="next"), pr(7, ["DISMISSED"], next_cursor="a")]
        scans = iter([before, [*before[:4], pr(5, ["APPROVED"]), *before[5:]]])
        expected_pages = iter([(6, "next", opinions(["APPROVED"])),
                               (7, "a", opinions(["DISMISSED"], "b")), (7, "b", opinions([]))] * 2)

        def respond(*args):
            query = next(arg for arg in args if arg.startswith("query="))
            self.assertIn("writersOnly:true", "".join(query.split()))
            if "--paginate" in args:
                value = [{"data": {"repository": {"pullRequests": {"nodes": next(scans)}}}}]
            else:
                number, cursor, page = next(expected_pages)
                self.assertIn(f"number={number}", args)
                self.assertIn(f"cursor={cursor}", args)
                self.assertIn("after:$cursor", "".join(query.split()))
                value = {"data": {"repository": {"pullRequest": {"latestOpinionatedReviews": page}}}}
            return subprocess.CompletedProcess("gh", 0, json.dumps(value), "")

        with patch.object(queue, "gh", side_effect=respond), \
                patch.object(queue, "required_checks", return_value={"checks": [["CI Gate", "time"]]}), \
                patch.object(queue, "check_candidate", side_effect=lambda item: {"history": {"number": item["number"]}, "checks": [["CI Gate", "time"]]}) as checks:
            snapshot = queue.collect()
        self.assertIsNone(next(expected_pages, None))
        self.assertCountEqual([call.args[0]["number"] for call in checks.call_args_list], [3, 4, 5, 7, 3, 4, 7])
        self.assertEqual([row["history"]["number"] for row in snapshot["rows"]], [3, 4, 7])
        self.assertEqual(snapshot["blocked_numbers"], [1, 2, 5, 6])

    def test_preview_matches_the_desktop_format_and_rejects_missing_or_changed_results(self):
        numbers = {"repository": queue.REPO, "open_numbers": [1, 2], "blocked_numbers": [2]}
        checks = [["build", "today"]]
        snapshot = dict(numbers, rows=[{"history": {"number": 1}, "checks": checks}])
        preview = dict(numbers, rows=[{"number": 1, "checks": checks}])
        queue.verify_preview(snapshot, preview)
        for invalid in ({"status": "posted"}, dict(preview, repository="strands-agents/box"), dict(preview, rows=None), dict(preview, rows=[]),
                        dict(preview, rows=[{"number": 1, "checks": [["build", "yesterday"]]}]),
                        dict(preview, open_numbers=[]), dict(preview, blocked_numbers=[])):
            with self.subTest(invalid=invalid), self.assertRaises((KeyError, ValueError)):
                queue.verify_preview(snapshot, invalid)

    def test_changed_or_blocked_heads_are_not_ready(self):
        pr = dict(headRefOid="head", baseRefName="main", isDraft=False,
                  mergeable="MERGEABLE", reviewDecision="REVIEW_REQUIRED")
        before = {n: dict(pr, number=n) for n in range(1, 7)}
        after = {n: dict(pr) for n, pr in before.items() if n != 6}
        after[2]["headRefOid"] = "new"
        after[3]["baseRefName"] = "release"
        after[4]["reviewDecision"] = "APPROVED"

        def checks(candidate):
            return {"blocked": True} if candidate["number"] == 5 else {"history": candidate, "checks": [["CI Gate", "time"]]}

        with patch.object(queue, "open_requests", side_effect=[before, after]), \
                patch.object(queue, "required_checks", return_value={"checks": [["CI Gate", "time"]]}), \
                patch.object(queue, "check_candidate", side_effect=checks):
            snapshot = queue.collect()
        self.assertEqual([r["history"]["number"] for r in snapshot["rows"]], [1])
        self.assertEqual(snapshot["blocked_numbers"], [4, 5])
        self.assertEqual(snapshot["open_numbers"], [1, 2, 3, 4, 5])

    def test_github_failure_aborts_collection(self):
        failure = subprocess.CompletedProcess("gh", 1, "", "HTTP 403: unavailable")
        pr = dict(number=1, isDraft=False, mergeable="MERGEABLE", reviewDecision="REVIEW_REQUIRED")
        with patch.object(queue, "open_requests", return_value={1: pr}), patch.object(queue, "gh", return_value=failure):
            with self.assertRaises(subprocess.CalledProcessError):
                queue.collect()

    def test_missing_required_checks_cannot_mark_ready(self):
        empty = subprocess.CompletedProcess("gh", 1, "", "no required checks reported")
        with patch.object(queue, "gh", return_value=empty):
            self.assertIsNone(queue.check_candidate({"number": 1}))

    def test_other_passing_checks_cannot_replace_the_ci_gate(self):
        result = subprocess.CompletedProcess("gh", 0, json.dumps([
            {"name": "lint", "bucket": "pass", "completedAt": "today"}
        ]), "")
        with patch.object(queue, "gh", return_value=result):
            self.assertIsNone(queue.check_candidate({"number": 1}))

    def test_final_scan_rechecks_checks_and_review_on_the_same_commit(self):
        pr = dict(number=12, headRefOid='abc', baseRefName='main', isDraft=False,
                  mergeable='MERGEABLE', reviewDecision='REVIEW_REQUIRED')
        checked = {'history': pr, 'checks': [['build', 'first pass']]}
        for latest, reason in (({'blocked': True, 'reason':'Required checks pending'}, 'Required checks pending'),
                               ({'reason': 'Human marked a discussion blocking'}, 'Human marked a discussion blocking'),
                               ({'checks': [['build', 'new pass']]}, 'Waiting for verified checks and review')):
            with self.subTest(reason=reason), patch.object(queue, 'open_requests', return_value={12: pr}), \
                    patch.object(queue, 'check_candidate', side_effect=[checked, latest]):
                snapshot = queue.collect()
                self.assertEqual(snapshot['rows'], [])
                self.assertEqual([(r['number'], r['reason']) for r in snapshot['waiting']], [(12, reason)])

    def test_formal_approval_and_human_discussions(self):
        agent = {'login':'strandly-the-agent', '__typename':'User'}
        approved = dict(author=agent,state='APPROVED',commit={'oid':'current'},submittedAt='now')
        self.assertEqual(strandly_evidence([approved], 'current'), ('', 'now'))
        self.assertTrue(strandly_evidence([approved], 'new')[0])
        self.assertTrue(strandly_evidence([approved,dict(approved,state='DISMISSED')], 'current')[0])
        self.assertTrue(strandly_evidence([dict(approved,author={'login':'github-actions','__typename':'Bot'})], 'current')[0])
        thread = dict(isResolved=False,comments={'pageInfo':{'hasNextPage':False},'nodes':[
            {'author':{'login':'alice','__typename':'User'},'body':'Can you explain this naming choice?'},
            {'author':{'login':'some-bot','__typename':'Bot'},'body':'Blocking: example'}]})
        history = dict(headRefOid='current',assessments={'nodes':[approved]},
                       reviewThreads={'nodes':[thread],'pageInfo':{'hasNextPage':False}})
        self.assertEqual(review_evidence(history), ('', 'now'))
        history['opinions'] = {'nodes':[{'author':{'login':'reader','__typename':'User'},'state':'CHANGES_REQUESTED'}]}
        self.assertEqual(review_evidence(history)[0], 'Human requested changes')

    def test_waiting_excludes_already_human_approved_even_with_a_conflict(self):
        pr = dict(number=12, headRefOid='abc',baseRefName='main',isDraft=True,
                  mergeable='CONFLICTING',reviewDecision='APPROVED',writerDecision='APPROVED')
        with patch.object(queue,'open_requests',return_value={12:pr}):
            self.assertEqual(queue.collect()['waiting'], [])

    def test_connection_pages_keep_the_original_assessment_order(self):
        owner = {'id':'pr-id','assessments':{'nodes':['new'],'pageInfo':{'hasPreviousPage':True,'startCursor':'page'}}}
        data = {'data':{'node':{'page':{'nodes':['old'],'pageInfo':{'hasPreviousPage':False}}}}}
        with patch.object(queue,'gh',return_value=subprocess.CompletedProcess('gh',0,json.dumps(data),'')) as call:
            queue.complete_connection(owner,'assessments','PullRequest','timelineItems(last:100,before:$cursor)',True)
            self.assertIn('cursor=page', call.call_args.args)
        self.assertEqual(owner['assessments']['nodes'], ['old','new'])

    def test_risk_verifies_the_published_summary_and_the_reviewed_head_together(self):
        when = '2026-12-02T18:55:39Z'
        url = f'https://github.com/{queue.REPO}/pull/597#issuecomment-12345'
        run = dict(id=9, status='completed', updated_at='2026-12-02T18:56:00Z', head_branch='main',
                   path=f'.github/workflows/{WORKFLOW}', event='workflow_dispatch', head_repository={'full_name': queue.REPO})
        job = dict(id=10,name='publish',run_attempt=1,started_at='2026-12-02T18:55:00Z',completed_at=run['updated_at'])
        def response(body):
            return subprocess.CompletedProcess('gh',0,body,'')
        sha = 'f' * 40
        parser_group = '##[group]Run strands-agents/devtools/strands-command/actions/strands-input-parser@main'
        setup_log = '\n'.join(f'{when} {line}' for line in (
            parser_group, '  head_sha: ' + sha, '##[endgroup]',
            'Building prompts - mode: reviewer, issue: 597, is PR: true'))
        for invalid in (setup_log.replace('597', '598'), setup_log.replace('mode: reviewer', 'mode: implementer'),
                        setup_log.replace('head_sha:', 'another_input:'), setup_log.replace(parser_group, 'other step'),
                        setup_log.replace('  head_sha:', '##[endgroup]\n' + when + '   head_sha:'),
                        setup_log.replace('##[endgroup]', '  head_sha: ' + 'e' * 40 + '\n' + when + ' ##[endgroup]')):
            self.assertIsNone(parser_review_head(invalid, 597))
        setup = dict(id=11, name='prepare-review', run_attempt=1, conclusion='success')
        for line, expected in ((f'INFO: The requested URL is {url}', None),
                               (f'{when} INFO | write_executor | Function output: Ignored: {url}', None),
                               (f'{when} INFO | write_executor | Function output: Comment added successfully: {url} (created: {when})', sha),
                               (f'{when} INFO | write_executor | Function output: PR comment added: {url}0', None),
                               (f'{when} INFO | write_executor | Function output: PR comment added: {url}', sha)):
            receipts = [response(json.dumps([{'workflow_runs': [run]}])), response(json.dumps([{'jobs': [job, setup]}])),
                        response(line), response(setup_log)]
            with patch.object(queue, 'gh', side_effect=receipts):
                self.assertEqual(publication_evidence(url, when, queue.gh), expected)

        other = dict(run, id=8)
        calls = [response(json.dumps([{'workflow_runs': [run, other]}])),
                 response(json.dumps([{'jobs': [job, dict(setup, run_attempt=2)]}])),
                 response(f'{when} INFO | write_executor | Function output: PR comment added: {url}'),
                 response(json.dumps([{'jobs': [setup]}]))]
        with patch.object(queue, 'gh', side_effect=calls):
            self.assertIsNone(publication_evidence(url, when, queue.gh))

    def test_shared_account_signoff_requires_the_publication_receipt_for_that_url(self):
        when = '2026-12-02T18:55:39Z'
        url = f'https://github.com/{queue.REPO}/pull/597#issuecomment-12345'
        run = dict(id=9, status='completed', updated_at='2026-12-02T18:56:00Z', head_branch='main',
                   path=f'.github/workflows/{WORKFLOW}', event='workflow_dispatch', head_repository={'full_name': queue.REPO})
        job = dict(id=10,name='publish',started_at='2026-12-02T18:55:00Z',completed_at=run['updated_at'])
        def response(body):
            return subprocess.CompletedProcess('gh',0,body,'')
        for line, matches in ((f'INFO: The requested URL is {url}',False),
                              (f'{when} INFO | write_executor | Function output: PR comment added: {url}0',False),
                              (f'{when} INFO | write_executor | Function output: PR comment added: {url}',True)):
            receipts = [response(json.dumps([{'workflow_runs':[run]}])),response(json.dumps([{'jobs':[job]}])),response(line)]
            queue.posted_by_strandly.cache_clear()
            with patch.object(queue,'gh',side_effect=receipts):
                self.assertEqual(queue.verified_action({'createdAt':when,'url':url}),matches)
                self.assertFalse(queue.verified_action({'createdAt':when,'url':url,'lastEditedAt':when}))
