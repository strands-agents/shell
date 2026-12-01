# Proposal: Choose compatibility references for Shell commands

An agent that runs `readlink -f path` expects a particular path on standard output. A reviewer needs to know which behavior the command promises when a path component is missing. This draft proposes how to choose that reference for existing commands, builtins, and future additions. Maintainers still need to agree on the policy and verify each command’s supported surface.

## Why start with POSIX.1-2024?

The Portable Operating System Interface (POSIX) defines behavior that scripts can rely on across implementations. Its *Shell and Utilities* volume describes shell grammar separately from individual utilities. Utility pages cover operands, options, input, output, and exit status. A reviewer can cite a specific requirement even when two hosts behave differently. Where the standard leaves behavior unspecified, the project can choose and document a result. [POSIX.1-2024, Shell and Utilities](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/contents.html)

The 2024 edition (Issue 8) gives contributors a fixed edition and covers utilities added since Issue 7, including `readlink`. Its `readlink` page also explains why it omits `-f`. That boundary is useful: Shell implements canonicalization, so a second reference can describe the supported extension. An older edition would leave even the basic invocation without that utility page. [POSIX `readlink`, including change history and rationale](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/readlink.html) · [Shell implementation](../../../src/commands/readlink.rs)

GNU Coreutils provides an executable comparison for many file and text commands. Bash provides one for shell-language extensions. Neither covers the whole inventory: `jq`, `curl`, and `rev` have their own upstream implementations. Choosing whatever happens to be installed on a contributor’s machine also makes expectations change with the host. The existing comparison suite records versions, including Bash 5.2.15, GNU Coreutils 8.32, and jq 1.8.1. Those versions give us reproducible starting points. [Differential test guide](../../../tests/differential/README.md)

## Proposed entries in the command reference

For each command, record the reference and edition or version, supported invocations, and intentional differences visible to a caller. Link a test for behavior that is easy to misinterpret. Apply the same rule to builtins. The public [command reference](https://strandsagents.com/docs/user-guide/shell/commands/) already lists supported flags and known gaps.

| Command or feature | Proposed reference | What to record |
|---|---|---|
| `readlink` | POSIX.1-2024 for reading a link target; GNU Coreutils 8.32 for supported canonicalization options | Show which path components must exist for `-f`, `-e`, and `-m`. |
| `grep`, `sed`, `find`, `xargs` | The corresponding POSIX utility page | Identify supported extensions separately and name the upstream utility and version used to test each one. |
| `base64`, `mktemp`, `whoami` | GNU Coreutils 8.32 | List supported options and check output and exit status against the named release. |
| `cd`, `read`, `shopt` | POSIX for the supported `cd` and `read` behavior; Bash 5.2.15 for `shopt` | Describe effects on the running shell, including which settings `shopt` recognizes. |
| `jq`, `rev`, `curl` | Each command’s upstream project | Start with jq 1.8.1 and the util-linux `rev` 2.37.4 used in review. Select a curl version and document Shell’s network and credential policies alongside supported options. |
| Shell-specific behavior | The Shell command reference and a regression test | Describe what callers observe when Shell’s execution environment changes the result. |

## Try the policy on existing commands

Start with `readlink` and `jq` to exercise both a standardized utility with extensions and a utility with its own language. Compare each documented invocation with the selected reference. Check output, diagnostics, exit status, and effects on files or shell state as applicable. Record intentional differences alongside the supported options so reviewers can distinguish a defect from a request to expand support.

Before expanding the inventory, maintainers should decide where to maintain version pins and how to review upgrades when a newer reference changes behavior. Adopting this proposal would establish a review method. A claim of full POSIX conformance would require separate evidence.
