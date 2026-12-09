const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const syncRisk = require('../.github/strands/pr-risk.cjs');

const sha = 'a'.repeat(40);
const next = 'b'.repeat(40);
const repo = { owner: 'org', repo: 'project' };
function assessment(level, head = sha) {
  return { author: { login: 'github-actions', __typename: 'Bot' },
    body: `**Assessment**: Comment (reviewed head ${head})\n\n**Risk: ${level}.** Affects one command.` };
}

function fixture({ assigned = [], pages = [[]] } = {}) {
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
  async function graphql(_query, variables) {
    const { number, before, ...destination } = variables;
    assert.deepEqual(destination, repo);
    assert.equal(number, 42);
    const i = before === null ? 0 : Number(before);
    return { repository: { pullRequest: { timelineItems: {
      nodes: [...pages[i]], pageInfo: { hasPreviousPage: i + 1 < pages.length, startCursor: String(i + 1) },
    } } } };
  }
  const apply = (number = '42') => syncRisk({ github: { rest: { pulls, issues }, graphql }, repo, number });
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
    { ...valid, author: { login: 'another', __typename: 'Bot' } }, { ...valid, editor: { login: 'someone-else' } },
    { ...valid, state: 'DISMISSED' }, { ...valid, commit: { oid: next } }, assessment('unrated'),
    { ...valid, body: valid.body.replace(sha, sha.slice(0, 7)) }, { ...valid, body: valid.body.replace(' Affects one command.', '') },
    { ...valid, body: `A comment quoting the review\n${valid.body}` }]) {
    const f = fixture({ assigned: ['bug', 'risk:high'], pages: [[item]] });
    await f.apply(); assert.deepEqual([...f.labels], ['bug']);
  }
  const f = fixture({ assigned: ['risk:low'], pages: [[valid, assessment('unrated')]] });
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
    assert.ok(text.includes("require('./.github/strands/pr-risk.cjs')"));
    assert.ok(text.includes('await syncRisk({ github, repo: context.repo, number: process.env.PR_NUMBER })'));
  }
});

test('the review receives the criteria from the commit running the workflow', () => {
  const prepare = job('auto-strandly-review.yml', 'prepare-review');
  assert.ok(prepare.includes('ref: ${{ github.sha }}'));
  assert.ok(prepare.includes("fs.readFileSync('.github/strands/pr-risk.md', 'utf8')"));
  assert.ok(prepare.includes('system_prompt_suffix: ${{ steps.prompt.outputs.suffix }}'));
});
