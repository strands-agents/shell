const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const { runInNewContext } = require('node:vm');

const workflow = readFileSync(path.join(__dirname, '../.github/workflows/bot-pr-review-gate.yml'), 'utf8');
const script = workflow.match(/^([ ]+)script: \|\n((?:(?:\1  .*)?\n)+)/m)[2];
const env = Object.fromEntries(
  Array.from(workflow.matchAll(/^ +([A-Z_]+): '([^']+)'$/gm), ([, key, value]) => [key, value])
);

async function gateFailures(user, maintainerLogins = []) {
  const failures = [];
  const pr = { number: 1, user, base: { ref: 'main' }, labels: [] };
  await runInNewContext(`(async () => { ${script} })()`, {
    context: { payload: { pull_request: pr }, repo: { owner: 'example', repo: 'example' } },
    github: {
      rest: {
        pulls: { listCommits: 'commits', listReviews: 'reviews' },
        repos: { getCollaboratorPermissionLevel: async () => ({ data: { role_name: 'maintain' } }) },
      },
      paginate: async endpoint => endpoint === 'reviews'
        ? maintainerLogins.map(login => ({ user: { login }, state: 'APPROVED' }))
        : [],
    },
    core: { setFailed: message => failures.push(message) },
    process: { env },
  });
  return failures;
}

test('requires maintainer approval for the Strandly-Box account after a rename', async () => {
  const failures = await gateFailures({ id: 367254566, login: 'renamed-service', type: 'User' });
  assert.equal(failures.length, 1);
  assert.match(failures[0], /Currently have 0\/1/);
});

test('a user with the Strandly-Box login and a different ID keeps the normal review path', async () => {
  const failures = await gateFailures({ id: 123, login: 'strandly-box', type: 'User' });
  assert.deepEqual(failures, []);
});

test('passes at the required number of distinct maintainer approvals', async () => {
  const author = { id: 367254566, login: 'strandly-box', type: 'User' };
  assert.deepEqual(await gateFailures(author, ['alice']), []);
});
