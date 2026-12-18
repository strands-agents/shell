const fs = require('node:fs');
const path = require('node:path');

module.exports = function buildReviewPrompt(root = __dirname) {
  const read = (name) => fs.readFileSync(path.join(root, name), 'utf8');
  const directory = path.join(root, 'review-components');
  const guides = fs.existsSync(directory) ? fs.readdirSync(directory, { withFileTypes: true }) : [];
  const names = guides.filter((entry) => entry.isFile() && entry.name.endsWith('.md'))
    .map((entry) => entry.name).sort();

  return [
    read('reviewer-system-prompt.md').trimEnd(),
    ...names.map((name) => read(path.join('review-components', name)).trimEnd()),
    read('pr-risk.md'),
  ].join('\n\n');
};
