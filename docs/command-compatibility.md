# Command compatibility

Look up a command to see its proposed compatibility reference and assessment status. **Under assessment** means the review is open. The two pilots below record results for specific invocations. Every existing command, including both pilots, has this status. A passing example establishes only the behavior it exercised.

[Command inventory](#command-inventory) · [readlink pilot](#readlink) · [jq pilot](#jq) · [How to review a command](#choosing-and-updating-a-reference)

## Command inventory

The inventory covers the names in the [command registry](../src/commands/mod.rs), the [builtin registry](../src/builtins/mod.rs), and [commands handled directly by the shell](../src/exec.rs). A name with multiple implementations has one entry. Shell keywords, user-defined functions, and commands supplied by an embedding application are outside this inventory. In the reference column, **POSIX** means the *Shell and Utilities* volume of the Portable Operating System Interface, 2024 edition. Options added by individual tools need their own reference.

| Command | Behavior to review | Proposed reference | Status |
|---|---|---|---|
| `.` | Run a file in the current shell. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_19) | Under assessment |
| `:` | Return success. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_17) | Under assessment |
| `[` | Evaluate a conditional expression. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/test.html) | Under assessment |
| `alias` | Define or display command aliases. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/alias.html) | Under assessment |
| `base64` | Encode or decode data in Base64. | [GNU Coreutils 8.32](https://github.com/coreutils/coreutils/tree/v8.32) | Under assessment |
| `basename` | Extract the last component of a path. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/basename.html) | Under assessment |
| `break` | Leave a loop. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_16) | Under assessment |
| `builtin` | Invoke a shell builtin by name. | [Bash 5.2.15](../tests/differential/README.md) | Under assessment |
| `cat` | Copy file contents to standard output. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/cat.html) | Under assessment |
| `cd` | Change the working directory. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/cd.html) | Under assessment |
| `chmod` | Change file permission bits. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/chmod.html) | Under assessment |
| `command` | Look up or invoke a command. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/command.html) | Under assessment |
| `continue` | Begin the next loop iteration. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_18) | Under assessment |
| `cp` | Copy files or directories. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/cp.html) | Under assessment |
| `curl` | Send a request under Shell’s network and credential policies. | [curl (version open)](https://curl.se/docs/manpage.html) + Shell policy | Under assessment |
| `cut` | Select fields or portions of each input line. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/cut.html) | Under assessment |
| `date` | Print a date and time. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/date.html) | Under assessment |
| `dirname` | Print the directory portion of a path. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/dirname.html) | Under assessment |
| `echo` | Print arguments. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/echo.html) | Under assessment |
| `env` | Display the environment or run a command in a modified environment. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/env.html) | Under assessment |
| `eval` | Interpret arguments as shell code. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_20) | Under assessment |
| `exec` | Apply redirections or transfer control to a command. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_21) | Under assessment |
| `exit` | Exit the current shell. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_22) | Under assessment |
| `export` | Mark variables for inclusion in child environments. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_23) | Under assessment |
| `false` | Return failure. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/false.html) | Under assessment |
| `find` | Visit files and evaluate a search expression. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/find.html) | Under assessment |
| `getopts` | Read command options from positional parameters. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/getopts.html) | Under assessment |
| `grep` | Select lines that match a pattern. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/grep.html) | Under assessment |
| `hash` | Inspect or manage command lookup information. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/hash.html) | Under assessment |
| `head` | Print the beginning of input. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/head.html) | Under assessment |
| `id` | Print user and group identifiers. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/id.html) | Under assessment |
| `jq` | [Run a filter on JSON input](#jq). | [jq 1.8.1](https://github.com/jqlang/jq/releases/tag/jq-1.8.1) | Under assessment |
| `lash` | Run a script or command string with the [Shell interpreter](../src/exec.rs). | [Shell interpreter](../src/exec.rs) | Under assessment |
| `ln` | Create a link. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/ln.html) | Under assessment |
| `local` | Declare a function-local variable. | [Bash 5.2.15](../tests/differential/README.md) | Under assessment |
| `ls` | List directory entries. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/ls.html) | Under assessment |
| `lua` | Run Lua code in Shell’s embedded interpreter. | [Lua 5.4](https://www.lua.org/manual/5.4/) + Shell libraries | Under assessment |
| `mkdir` | Create directories. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/mkdir.html) | Under assessment |
| `mktemp` | Create a temporary file or directory. | [GNU Coreutils 8.32](https://github.com/coreutils/coreutils/tree/v8.32) | Under assessment |
| `mv` | Move or rename a file. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/mv.html) | Under assessment |
| `printf` | Format and print arguments. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/printf.html) | Under assessment |
| `pwd` | Print the working directory. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/pwd.html) | Under assessment |
| `read` | Read input into shell variables. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/read.html) | Under assessment |
| `readlink` | [Read a link target or resolve a path](#readlink). | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/readlink.html) + [GNU Coreutils 8.32](https://github.com/coreutils/coreutils/tree/v8.32) | Under assessment |
| `readonly` | Mark variables as read-only. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_24) | Under assessment |
| `return` | Return from a function or sourced file. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_25) | Under assessment |
| `rev` | Reverse each input line. | [util-linux 2.37.4](https://github.com/util-linux/util-linux/blob/v2.37.4/text-utils/rev.c) | Under assessment |
| `rm` | Remove files or directories. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/rm.html) | Under assessment |
| `rmdir` | Remove empty directories. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/rmdir.html) | Under assessment |
| `sed` | Apply editing commands to input lines. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/sed.html) | Under assessment |
| `set` | Inspect or change shell options and positional parameters. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_26) | Under assessment |
| `sh` | Run a script or command string with the [Shell interpreter](../src/exec.rs). | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/sh.html) | Under assessment |
| `shift` | Shift positional parameters. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_27) | Under assessment |
| `shopt` | Inspect or change Bash-style shell options. | [Bash 5.2.15](../tests/differential/README.md) | Under assessment |
| `sleep` | Wait for a duration. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/sleep.html) | Under assessment |
| `sort` | Sort input lines. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/sort.html) | Under assessment |
| `source` | Run a file in the current shell. | [Bash 5.2.15](../tests/differential/README.md) | Under assessment |
| `tail` | Print the end of input. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/tail.html) | Under assessment |
| `tee` | Copy input to standard output and files. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/tee.html) | Under assessment |
| `test` | Evaluate a conditional expression. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/test.html) | Under assessment |
| `touch` | Update file timestamps or create a file. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/touch.html) | Under assessment |
| `tr` | Translate or delete characters. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/tr.html) | Under assessment |
| `trap` | Specify shell actions for signals or events. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_29) | Under assessment |
| `true` | Return success. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/true.html) | Under assessment |
| `type` | Describe how the shell resolves a command name. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/type.html) | Under assessment |
| `umask` | Inspect or set the file creation mask. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/umask.html) | Under assessment |
| `unalias` | Remove aliases. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/unalias.html) | Under assessment |
| `uname` | Print system identification information. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/uname.html) | Under assessment |
| `uniq` | Process adjacent repeated lines. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/uniq.html) | Under assessment |
| `unset` | Remove a shell variable or function. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_30) | Under assessment |
| `wait` | Wait for background work. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/wait.html) | Under assessment |
| `wc` | Count lines, words, or bytes. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/wc.html) | Under assessment |
| `which` | Locate commands using Shell’s lookup rules. | [Shell command lookup](../src/builtins/which.rs) | Under assessment |
| `whoami` | Print the effective username. | [GNU Coreutils 8.32](https://github.com/coreutils/coreutils/tree/v8.32) | Under assessment |
| `xargs` | Build command invocations from input. | [POSIX](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/xargs.html) | Under assessment |

## Pilot results

The following observations come from the native Linux ARM64 `strands-shell -c` entry point at [`91ce271`](https://github.com/strands-agents/shell/commit/91ce2713903230da83533a2c1c259e368abab889), using the `C` locale. Each case ran in a fresh shell. The comparison checked standard output, standard error, and exit status. Other platforms, bindings, options, and input combinations remain open for assessment.

### `readlink`

**Under assessment.** POSIX.1-2024 specifies how to print the target stored in a symbolic link, suppress the final newline with `-n`, and report an error for a regular file. GNU Coreutils 8.32 provides the comparison for `-f`, `-e`, and `-m`, which resolve a path to an absolute name. [POSIX specification and rationale](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/readlink.html) · [Implementation](../src/commands/readlink.rs) · [Integration tests](../tests/shell_integration.rs)

| Invocation and setup | Observed Shell behavior | Comparison |
|---|---|---|
| `readlink link`, after `ln -s dest link` | Printed `dest` followed by a newline. Exited 0 even though `dest` was absent. | Matches POSIX and GNU 8.32. |
| `readlink -n link`, with the same link | Printed the four bytes `dest` and exited 0. | Matches POSIX and GNU 8.32. |
| `readlink plain`, after `touch plain` | Wrote a diagnostic to standard error, left standard output empty, and exited 1. | POSIX requires a diagnostic and failure. GNU 8.32 failed silently. |
| `readlink -f /tmp/absent`, with only the last component missing | Printed `/tmp/absent` and exited 0. | Matches GNU 8.32. |
| `readlink -e /tmp/absent`, with the same missing component | Produced no output and exited 1. | Matches GNU 8.32. |
| `readlink -m /tmp/no-dir/leaf`, with `no-dir` absent | Printed `/tmp/no-dir/leaf` and exited 0. | Matches GNU 8.32. |

### `jq`

**Under assessment.** The reference is jq 1.8.1, the version used for the repository’s recorded comparisons. `jq` reads JSON and applies a filter to produce output. The examples with input below passed that text through a pipe. [jq 1.8 manual](https://jqlang.org/manual/v1.8/) · [Implementation](../src/commands/jq.rs) · [Recorded filter examples](../tests/differential/cases/jq_basic.sh)

| Invocation | Input | Observed Shell behavior | Comparison with jq 1.8.1 |
|---|---|---|---|
| `jq -r .name` | `{"name":"Ada"}` | Printed `Ada` and exited 0. | Matches. |
| `jq .name` | `{}` | Printed `null` and exited 0. | Matches. |
| `jq -c '[.[] \| select(. > 1)]'` | `[1,2,3]` | Printed `[2,3]` and exited 0. | Matches. |
| `jq -ne false` | No input required | Printed `false` and exited 1. | Matches. |
| `jq .` | `not json` | Left standard output empty, wrote a parse error to standard error, and exited 5. | Same streams and status. The diagnostic wording differs. |
| `jq --version` | No input required | Rejected the option and exited 1. | Upstream printed `jq-1.8.1` and exited 0. Whether Shell should support this option is open. |

## Choosing and updating a reference

Use POSIX.1-2024 where it defines the invocation. Its utility pages describe the operands, output, diagnostics, and exit status that portable scripts can rely on. The 2024 edition added a page for `readlink` and explains why it omits `-f`. For an extension or a command such as `jq`, choose the upstream implementation and version that define the behavior. The [differential test guide](../tests/differential/README.md) records Bash 5.2.15, GNU Coreutils 8.32, and jq 1.8.1 for existing comparisons.

When reviewing a command, add the tested invocation, reference version, Shell revision, and observed result here. Identify which differences maintainers have accepted and which remain open. Keep the command under assessment until maintainers have reviewed its supported options, failure cases, and evidence. When adding a command or changing a reference version, update its inventory entry in the same change.
