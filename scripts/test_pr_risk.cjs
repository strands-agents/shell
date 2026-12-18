const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const syncRisk = require('../.github/strands/pr-risk.cjs');
const buildReviewPrompt = require('../.github/strands/review-prompt.cjs');

const sha = 'a'.repeat(40);
const next = 'b'.repeat(40);
const repo = { owner: 'org', repo: 'project' };
function assessment(level, head = sha) {
  return { author: { login: 'github-actions', __typename: 'Bot' },
    url: `https://github.com/org/project/pull/42#issuecomment-${head}`, createdAt: '2026-12-09T01:00:00Z',
    body: `**Assessment**: Comment (reviewed head ${head})\n\n**Risk: ${level}.** Affects one command.` };
}

function fixture({ assigned = [], pages = [[]], verifyHead = item => item.url.split('#issuecomment-')[1] } = {}) {
  const labels = new Set(assigned);
  const definitions = new Set(assigned);
  const writes = [];
  const pr = { state: 'open', base: { ref: 'main' }, head: { sha } };
  const pulls = {
    async get(target) {
      assert.deepEqual(target, { ...repo, pull_number: 42 });
      return { data: { ...pr, head: { ...pr.head }, labels: [...labels].map(name => ({ name })) } };
    },
  };
  function target(args) {
    assert.deepEqual({ owner: args.owner, repo: args.repo, issue_number: args.issue_number }, { ...repo, issue_number: 42 });
  }
  const issues = {
    async getLabel({ name }) {
      if (!definitions.has(name)) throw Object.assign(new Error('Missing label'), { status: 404 });
    },
    async createLabel({ name }) { writes.push(['create', name]); definitions.add(name); },
    async removeLabel(args) { target(args); writes.push(['remove', args.name]); labels.delete(args.name); },
    async addLabels(args) {
      target(args);
      const [name] = args.labels;
      assert.ok(definitions.has(name));
      writes.push(['add', name]); labels.add(name);
    },
  };
  async function graphql(query, variables) {
    for (const field of ['url', 'lastEditedAt', 'createdAt', 'submittedAt', 'commit { oid }']) assert.ok(query.includes(field));
    const { number, before, ...destination } = variables;
    assert.deepEqual(destination, repo);
    assert.equal(number, 42);
    const i = before === null ? 0 : Number(before);
    return { repository: { pullRequest: { timelineItems: {
      nodes: [...pages[i]], pageInfo: { hasPreviousPage: i + 1 < pages.length, startCursor: String(i + 1) },
    } } } };
  }
  const apply = (number = '42') => syncRisk({ github: { rest: { pulls, issues }, graphql }, repo, number, ...(verifyHead && { verifyHead }) });
  return { apply, labels, definitions, writes, issues, pr, pages };
}

for (const level of ['low', 'medium', 'high']) {
  test(`assigns the published ${level} rating once and preserves unrelated labels`, async () => {
    const f = fixture({ assigned: ['bug', 'strandly:low-risk'], pages: [[assessment(level)]] });
    await f.apply(); await f.apply();
    assert.deepEqual([...f.labels], ['bug', 'strandly:low-risk', `risk:${level}`]);
    assert.deepEqual(f.writes, [['create', `risk:${level}`], ['add', `risk:${level}`]]);
  });
}

test('a new head clears only old risk labels and a delayed cleanup retains its new assessment', async () => {
  const f = fixture({ assigned: ['bug', 'Risk:High', 'risk:low'], pages: [[assessment('low')]] });
  f.pr.head.sha = next;
  await f.apply();
  assert.deepEqual([...f.labels], ['bug']);
  f.pages[0].push(assessment('high', next), assessment('low'));
  await f.apply(); await f.apply();
  assert.deepEqual([...f.labels], ['bug', 'risk:high']);
});

test('uses the newest current assessment across timeline pages and accepts a formal review', async () => {
  const review = assessment('medium');
  review.body = review.body.replace(`head ${sha}`, `at \`${sha}\``);
  const f = fixture({ pages: [[assessment('high', next)], [assessment('low'), { ...review, state: 'COMMENTED', commit: { oid: sha } }]] });
  await f.apply();
  assert.deepEqual([...f.labels], ['risk:medium']);
});

test('leaves a PR unrated without a trusted, explained, current rating', async () => {
  const valid = assessment('low');
  for (const item of [null, { ...valid, author: { login: 'github-actions', __typename: 'User' } },
    { ...valid, author: { login: 'another', __typename: 'Bot' } }, { ...valid, lastEditedAt: '2026-12-09T02:00:00Z' },
    { ...valid, state: 'DISMISSED' }, { ...valid, commit: { oid: next } }, assessment('unrated'),
    { ...valid, body: valid.body.replace(sha, sha.slice(0, 6)) }, { ...valid, body: valid.body.replace(' Affects one command.', '') },
    { ...valid, body: `A comment quoting the review\n${valid.body}` }]) {
    const f = fixture({ assigned: ['bug', 'risk:high'], pages: [[item]] });
    await f.apply(); assert.deepEqual([...f.labels], ['bug']);
  }
  const f = fixture({ assigned: ['risk:low'], pages: [[valid, assessment('unrated')]] });
  await f.apply(); assert.deepEqual([...f.labels], []);
});

test('requires the exact publication receipt and the commit recorded by its review run', async () => {
  const current = assessment('low', next);
  for (const url of [assessment('low', sha).url, assessment('low', next.slice(0, 7) + 'c'.repeat(33)).url,
    'https://github.com/org/project/pull/42#issuecomment-other']) {
    const f = fixture({ assigned: ['bug', 'risk:high'], pages: [[current, { ...current, url, body: current.body.replace(next, next.slice(0, 7)) }]] });
    f.pr.head.sha = next;
    await f.apply();
    assert.deepEqual([...f.labels], ['bug']);
  }
});

test('the production verifier rejects a publication outside this repository', async () => {
  const item = { ...assessment('low'), url: 'https://github.com/other/project/pull/42#issuecomment-123' };
  const f = fixture({ assigned: ['bug', 'risk:high'], pages: [[item]], verifyHead: null });
  await f.apply();
  assert.deepEqual([...f.labels], ['bug']);
});

test('a verification failure clears the previous label and reports the error', async () => {
  const f = fixture({ assigned: ['bug', 'risk:low'], pages: [[assessment('high')]],
    verifyHead: () => { throw new Error('Review evidence unavailable'); } });
  await assert.rejects(f.apply(), /evidence unavailable/);
  assert.deepEqual([...f.labels], ['bug']);
});

test('accepts common Markdown and capitalization only with an explained rating', async () => {
  for (const line of ['**Risk: Medium.** One flag changes.', '**Risk:** medium. One flag changes.']) {
    const event = assessment('medium');
    event.body = `**Assessment:** Approve (reviewed at \`${sha.slice(0, 7)}\`)\n\n${line}`;
    const f = fixture({ pages: [[event]] });
    await f.apply(); assert.deepEqual([...f.labels], ['risk:medium']);
  }
  const event = assessment('low');
  event.body = event.body.replace('low.', 'medium or high.');
  const f = fixture({ assigned: ['risk:low'], pages: [[event]] });
  await f.apply(); assert.deepEqual([...f.labels], []);
});

test('repairs a head that advances during the label write', async () => {
  const f = fixture({ pages: [[assessment('low'), assessment('high', next)]] });
  const add = f.issues.addLabels;
  f.issues.addLabels = async args => { await add(args); f.pr.head.sha = next; };
  await f.apply(); assert.deepEqual([...f.labels], ['risk:high']);
});

test('closed and retargeted pull requests and invalid numbers cannot change labels', async () => {
  for (const changes of [{ state: 'closed' }, { base: { ref: 'release' } }]) {
    const f = fixture({ assigned: ['risk:high'] }); Object.assign(f.pr, changes);
    await f.apply(); assert.deepEqual(f.writes, []);
  }
  await assert.rejects(fixture().apply('-1'), /pull request number/);
});

test('handles concurrent label creation only if the label now exists', async () => {
  for (const exists of [true, false]) {
    const f = fixture({ pages: [[assessment('high')]] });
    f.issues.createLabel = async ({ name }) => {
      if (exists) f.definitions.add(name);
      throw Object.assign(new Error('Already exists'), { status: 422 });
    };
    if (exists) { await f.apply(); assert.deepEqual([...f.labels], ['risk:high']); }
    else { await assert.rejects(f.apply(), /Missing label/); assert.deepEqual(f.writes, []); }
  }
});

test('recovers after a failed write without changing other labels', async () => {
  const f = fixture({ assigned: ['bug', 'risk:low'], pages: [[assessment('high')]] });
  const add = f.issues.addLabels;
  f.issues.addLabels = async () => { throw new Error('API unavailable'); };
  await assert.rejects(f.apply(), /API unavailable/);
  f.issues.addLabels = add;
  await f.apply(); assert.deepEqual([...f.labels], ['bug', 'risk:high']);
});

const workflows = path.join(__dirname, '../.github/workflows');
function job(file, name) {
  const text = fs.readFileSync(path.join(workflows, file), 'utf8');
  const start = text.split(`\n  ${name}:\n`)[1];
  assert.ok(start, `Missing ${name} in ${file}`);
  return start.split(/\n  [\w-]+:\n/)[0];
}

test('the review and push jobs reconcile the same PR with the trusted publisher', () => {
  const publish = job('auto-strandly-review.yml', 'publish-risk');
  const clear = job('auto-strandly-review.yml', 'clear-old-risk');
  assert.ok(publish.includes('needs: [prepare-review, review, publish]'));
  assert.ok(clear.includes("github.event.action == 'synchronize'"));
  for (const [text, pr] of [[publish, 'inputs.pull_number'], [clear, 'github.event.pull_request.number']]) {
    assert.ok(text.includes('PR_NUMBER: ${{ ' + pr + ' }}'));
    assert.ok(text.includes('group: pr-risk-${{ ' + pr + ' }}'));
    assert.ok(text.includes('ref: ${{ github.sha }}'));
    assert.ok(text.includes('actions: read'));
    assert.match(text, /^      pull-requests: write$/m);
    assert.match(text, /^      issues: write$/m);
    assert.ok(text.includes('GH_TOKEN: ${{ github.token }}'));
    assert.ok(text.includes('            scripts/review_publication.py'));
    assert.ok(text.includes('actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1'));
    assert.ok(text.includes("require('./.github/strands/pr-risk.cjs')"));
    assert.ok(text.includes('await syncRisk({ github, repo: context.repo, number: process.env.PR_NUMBER })'));
  }
});

test('the review receives the criteria from the commit running the workflow', () => {
  const prepare = job('auto-strandly-review.yml', 'prepare-review');
  assert.ok(prepare.includes('ref: ${{ github.sha }}'));
  for (const name of ['reviewer-system-prompt.md', 'pr-risk.md', 'review-components/*.md', 'review-prompt.cjs']) {
    assert.ok(prepare.includes(`            .github/strands/${name}\n`));
  }
  assert.ok(prepare.includes("require('./.github/strands/review-prompt.cjs')"));
  assert.ok(prepare.includes("core.setOutput('suffix', buildReviewPrompt())"));
  assert.ok(prepare.includes('system_prompt_suffix: ${{ steps.prompt.outputs.suffix }}'));
  const prompt = buildReviewPrompt();
  assert.ok(prompt.includes('**Assessment**'));
  assert.ok(prompt.endsWith(fs.readFileSync(path.join(__dirname, '../.github/strands/pr-risk.md'), 'utf8')));
});

test('the review prompt includes each component guide between the general instructions and the risk criteria', (t) => {
  const root = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'shell-review-'));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  fs.writeFileSync(path.join(root, 'reviewer-system-prompt.md'), 'General\n');
  fs.writeFileSync(path.join(root, 'pr-risk.md'), 'Risk\n');
  assert.equal(buildReviewPrompt(root), 'General\n\nRisk\n');

  const guides = path.join(root, 'review-components');
  fs.mkdirSync(guides);
  fs.writeFileSync(path.join(guides, 'second.md'), 'Second component\n');
  fs.writeFileSync(path.join(guides, 'first.md'), 'First component\n');
  fs.writeFileSync(path.join(guides, 'notes.txt'), 'Ignored');
  assert.equal(buildReviewPrompt(root), 'General\n\nFirst component\n\nSecond component\n\nRisk\n');
});
