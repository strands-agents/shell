## Human Overview

<!-- Required on every PR: a short overview in your own words of why this change exists (50 words). An AI agent MUST
NOT write it for you, except for the fallback below.
Unlike the Human readable summary below, this section is the human's own words.

Fallback when the human has not written one: the agent MAY add a "### Human Intent" sub-section that summarizes
the human's intent from only the prompts behind the changes in this PR, starting with the line "_Summarized by an
agent from the human's prompts._" The summary MUST NOT be longer than the human's prompts and MUST remove private,
confidential, or sensitive information. It MUST NOT mention anything security related; for security changes,
write "_No human overview provided._" and follow
https://github.com/strands-agents/shell/blob/main/SECURITY.md instead. It captures what the human wanted
and why, not the work done — that belongs in the rest of this description. -->

## Human readable summary

<!-- In two or three short sentences, say who encounters the problem, what happens today,
and what this change does for them. Use plain English. Keep this section text only. -->

**Author's assessed risk level**: Low | Medium | High <!-- Keep one level. -->

## Design and System changes

<!-- Keep one bold status on each line. Follow it with one short sentence in plain text.
On the Design line, name any primitive whose contract changes. On the System changes line,
name any primitive whose implementation or runtime behavior changes. -->
- **Design**: **Changed | Remains the same**. <!-- Explain why the design changes or stays the same. -->
<!-- If this changes what Shell offers or guarantees, explain the customer need and which product tenet supports the decision.
For a public API change, show a caller example and name the API design tenet that explains the interface choice.
See https://github.com/strands-agents/shell/blob/main/CONTRIBUTING.md#review-a-public-interface-change. -->
- **System changes**: **Minimal | Major | None.** <!-- Explain the effect on the running system. -->

## Detailed overview

- **Primitives** — <!-- Name each changed core operation or interface, such as a command or one
  of its options. Describe its behavior before and after. Write "None" if none change. -->
- **Test coverage** — <!-- Summarize what existing tests cover and what any new or updated tests
  add, including end-to-end tests. If verification was manual, say so. Give results and gaps in How we tested it. -->

<!-- Start each bullet with a short bold topic. Explain one change and its reason per bullet. -->

## How we tested it

<!-- Use one short bullet per check. Start with a bold label such as **Unit tests - added and updated**
or **Integration tests - added and ran manually**. Use labels that fit the change. Say what you checked,
what happened, and what you could not verify. -->

## Related Issues

<!-- Link to related issues using #issue-number format -->

## Documentation PR

<!-- Link to any related documentation PR -->

## Type of Change

<!-- Choose one of the following types of changes, delete the rest -->

Bug fix
New feature
Breaking change
Documentation update
Other (please describe):

## Checklist
- [ ] I have read the CONTRIBUTING document
- [ ] My change is focused and reasonably small; I have split unrelated work into separate PRs
- [ ] I have added any necessary tests that prove my fix is effective or my feature works
- [ ] I have updated the documentation accordingly
- [ ] I have added an appropriate example to the documentation to outline the feature, or no new docs are needed
- [ ] My changes generate no new warnings
- [ ] Any dependent changes have been merged and published

----

By submitting this pull request, I confirm that you can use, modify, copy, and redistribute this contribution, under the terms of your choice.
