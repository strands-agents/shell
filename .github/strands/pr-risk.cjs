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
          ... on IssueComment { author { login __typename } editor { login } body }
          ... on PullRequestReview { author { login __typename } editor { login } body state commit { oid } }
        }
      }
    }
  }
}`;

async function currentRating(github, repo, number, head) {
  let before = null;
  do {
    const { repository } = await github.graphql(assessmentQuery, { ...repo, number, before });
    const { nodes, pageInfo } = repository.pullRequest.timelineItems;
    for (const item of nodes.reverse()) {
      if (item?.author?.__typename !== 'Bot' || item.author.login !== 'github-actions') continue;
      const [heading, ...lines] = item.body.trim().split(/\r?\n/);
      const commit = /^\*\*Assessment\*\*: (?:Approve|Request Changes|Comment) \(reviewed (?:at|head) `?([a-f0-9]{40})`?\)\.?$/.exec(heading);
      if (commit?.[1] !== head || (item.commit && item.commit.oid !== head)) continue;
      if (item.state === 'DISMISSED' || (item.editor && item.editor.login !== item.author.login)) return null;
      const line = lines.find(line => line.trim());
      const level = /^\*\*Risk: (low|medium|high)\.\*\* [^\s].*/.exec(line || '');
      return level ? `risk:${level[1]}` : null;
    }
    before = pageInfo.hasPreviousPage ? pageInfo.startCursor : null;
  } while (before);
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
module.exports = async function syncRisk({ github, repo, number }) {
  if (!/^[1-9]\d*$/.test(number) || !Number.isSafeInteger(Number(number))) {
    throw new Error('Expected a pull request number.');
  }
  number = Number(number);
  const target = { ...repo, pull_number: number };
  let { data: pr } = await github.rest.pulls.get(target);
  for (let attempt = 0; attempt < 3; attempt++) {
    if (pr.state !== 'open' || pr.base.ref !== 'main') return;
    const head = pr.head.sha;
    const wanted = await currentRating(github, repo, number, head);
    await updateLabels(github.rest.issues, repo, number, pr.labels.map(label => label.name), wanted);
    ({ data: pr } = await github.rest.pulls.get(target));
    if (pr.head.sha === head) return;
  }
  throw new Error('The pull request kept changing during labeling. Retry for the latest commit.');
};
