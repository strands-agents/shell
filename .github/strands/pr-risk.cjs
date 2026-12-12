const { execFileSync } = require('node:child_process');
const path = require('node:path');

const colors = new Map([
  ['risk:low', 'c2e0c6'],
  ['risk:medium', 'fbca04'],
  ['risk:high', 'b60205'],
]);

// The PR timeline orders both summary comments and formal reviews by publication time.
const assessmentQuery = `query($owner: String!, $repo: String!, $number: Int!, $before: String) {
  repository(owner: $owner, name: $repo) {
    pullRequest(number: $number) {
      timelineItems(last: 50, before: $before, itemTypes: [ISSUE_COMMENT, PULL_REQUEST_REVIEW]) {
        pageInfo { hasPreviousPage startCursor }
        nodes {
          ... on IssueComment { author { login __typename } url lastEditedAt createdAt body }
          ... on PullRequestReview { author { login __typename } url lastEditedAt submittedAt body state commit { oid } }
        }
      }
    }
  }
}`;

function publishedHead(item) {
  const script = path.join(__dirname, '../../scripts/review_publication.py');
  const hint = /^<!-- strandly-review-run: ([1-9]\d{0,19}) -->$/m.exec(item.body)?.[1] || '';
  return execFileSync('python3', [script, item.url, item.submittedAt || item.createdAt, hint], { encoding: 'utf8' }).trim();
}

async function currentRating(github, repo, number, head, verifyHead) {
  let before = null;
  do {
    const { repository } = await github.graphql(assessmentQuery, { ...repo, number, before });
    const { nodes, pageInfo } = repository.pullRequest.timelineItems;
    for (const item of nodes.reverse()) {
      if (item?.author?.__typename !== 'Bot' || item.author.login !== 'github-actions') continue;
      const [heading, ...lines] = item.body.trim().split(/\r?\n/);
      const title = heading.replaceAll('**', '').trim();
      if (!/^assessment\s*:/i.test(title)) continue;
      const citation = /^assessment\s*:\s*(?:approve|request changes|comment)\s*\(reviewed (?:at|head) `?([a-f0-9]{7,40})`?\)\.?$/i.exec(title);
      if ((item.commit && item.commit.oid !== head) || (citation && !head.startsWith(citation[1].toLowerCase()))) continue;
      if (!item.url || !(item.createdAt || item.submittedAt) || verifyHead(item) !== head) {
        console.info(`No risk label for PR ${number}: the latest matching summary has no verified publication for this commit.`);
        return null;
      }
      if (item.lastEditedAt || item.state === 'DISMISSED') {
        console.info(`No risk label for PR ${number}: the verified assessment was edited, dismissed, or refers to another commit.`);
        return null;
      }
      const line = (lines.find(line => line.trim()) || '').replaceAll('**', '').trim();
      const level = /^risk\s*:\s*(low|medium|high)\.\s+\S/i.exec(line);
      if (!citation || !level) {
        console.info(`No risk label for PR ${number}: the verified assessment lacks a recognized heading or an explained risk level.`);
        return null;
      }
      return `risk:${level[1].toLowerCase()}`;
    }
    before = pageInfo.hasPreviousPage ? pageInfo.startCursor : null;
  } while (before);
  console.info(`No risk label for PR ${number}: no published assessment verifies commit ${head}.`);
  return null;
}

async function updateLabels(issues, repo, number, assigned, wanted) {
  const target = { ...repo, issue_number: number };
  for (const name of assigned) {
    const canonical = name.toLowerCase();
    if (!colors.has(canonical) || canonical === wanted) continue;
    try {
      await issues.removeLabel({ ...target, name });
    } catch (error) {
      if (error.status !== 404) throw error;
    }
  }
  if (wanted === null || assigned.some(name => name.toLowerCase() === wanted)) return;
  try {
    await issues.getLabel({ ...repo, name: wanted });
  } catch (error) {
    if (error.status !== 404) throw error;
    try {
      await issues.createLabel({
        ...repo, name: wanted, color: colors.get(wanted),
        description: `Strandly assessed this pull request as ${wanted.slice('risk:'.length)} risk.`,
      });
    } catch (creationError) {
      if (creationError.status !== 422) throw creationError;
      // Another PR can create the repository label between our read and write.
      await issues.getLabel({ ...repo, name: wanted });
    }
  }
  await issues.addLabels({ ...target, labels: [wanted] });
}

// Every trigger reconciles the live head, including a late synchronize event or review rerun.
module.exports = async function syncRisk({ github, repo, number, verifyHead = publishedHead }) {
  if (!/^[1-9]\d*$/.test(number) || !Number.isSafeInteger(Number(number))) {
    throw new Error('Expected a pull request number.');
  }
  number = Number(number);
  const target = { ...repo, pull_number: number };
  let { data: pr } = await github.rest.pulls.get(target);
  for (let attempt = 0; attempt < 3; attempt++) {
    if (pr.state !== 'open' || pr.base.ref !== 'main') return;
    const head = pr.head.sha;
    const assigned = pr.labels.map(label => label.name);
    let wanted;
    try {
      wanted = await currentRating(github, repo, number, head, verifyHead);
    } catch (error) {
      await updateLabels(github.rest.issues, repo, number, assigned, null);
      throw error;
    }
    await updateLabels(github.rest.issues, repo, number, assigned, wanted);
    ({ data: pr } = await github.rest.pulls.get(target));
    if (pr.head.sha === head) return;
  }
  throw new Error('The pull request kept changing during labeling. Retry for the latest commit.');
};
