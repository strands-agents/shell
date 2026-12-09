# Shell pull request risk

Use these criteria to rate a proposed change to Shell. Inspect the full diff against the base branch on every review, including a re-review. Include dependency changes, generated files, tests, and examples users can run.

## Choose a level

1. Identify who can observe the change and what can go wrong if it merges. Check default and opt-in configurations, supported platforms, existing callers, and stored data where relevant.
2. Pick the highest applicable level across the PR. **Low** preserves behavior, contracts, and safeguards. **Medium** changes behavior with bounded consequences and a practical recovery path. **High** changes an access boundary or creates a credible risk of widespread breakage, data loss, or loss of release integrity.
3. Explain likelihood separately from impact. Identify what must happen for the failure to occur, which tests cover that condition, and whether reverting restores the affected user or data. Assess the diff independently of the author's estimate. File names, line counts, and the number of passing tests cannot establish the level.

## Apply the criteria

| Area | Low | Medium | High |
| --- | --- | --- | --- |
| Built-in commands | Add a fixture for a command's existing output. | Add a formatting flag or change the exit status for one command and input. | Change how a destructive command selects its write targets in a way that can overwrite unrelated data. |
| Parsing and execution | Extract a private parsing helper while preserving the same accepted input and execution. | Correct one quoting or expansion case with a bounded compatibility impact. | Change shared expansion, redirection, or pipeline behavior in a way that can write to unintended files or break existing scripts across commands. |
| Files and host access | Document an existing read-only binding accurately. | Change an error message for an inaccessible path while preserving what callers can learn and access. | Change which paths the in-process kernel can read or write, how links resolve across a host binding, or how a read-only restriction is enforced. |
| Network and credentials | Correct the spelling of a `curl` option in help. | Change response formatting or retry behavior for the same authorized destination and credential scope. | Change the destinations a request may reach, which requests receive credentials, or which secrets appear in output. |
| Bindings and limits | Add a test that confirms existing Python and JavaScript behavior. | Add an optional binding argument or improve resource accounting within existing limits. | Change a default across bindings so callers lose data, or remove an execution or memory bound that protects the host. |
| Dependencies, checks, and delivery | Update a development tool with no effect on commands, checks, or packages. | Update a dependency with a verified effect on one command, or change how a review label is assigned. | Weaken a required host-access check, change who can publish packages, or change trusted build inputs in a way that can alter a released binary. |

For mixed changes, follow the data through every affected layer. A new display flag on one command can be medium. If the same change also alters where redirected output is written across commands, rate the complete PR high. Apply the same reasoning to executable examples and dependencies.

## Publish the assessment

Keep the assessment heading first and identify the reviewed commit by its full 40-character ID. On the next nonblank line, write `**Risk: high.**`, `**Risk: medium.**`, or `**Risk: low.**`, followed on the same line by one sentence explaining the consequence and likelihood. If the full diff is unavailable, write `**Risk: unrated.**` and explain what is missing. The workflow reads the rating from this published summary. The label is advisory and does not control approval, merging, or the Slack ready queue.

On its own line at the end of the summary, include `<!-- strandly-review-run: ID -->` with the numeric value of `GITHUB_RUN_ID`. The publisher uses this hint to find the workflow log and verifies the posted summary and commit independently.
