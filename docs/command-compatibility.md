# Command behaviors

This page names the behavior Strands Shell aims to provide when a script invokes a command. The proposed rule is to follow POSIX.1-2024 (Portable Operating System Interface) where it defines the supported operation. For behavior beyond POSIX, name the implementation and version that define it, such as GNU Coreutils 8.32. The same reference applies on macOS and Linux unless the command’s entry documents a platform-specific requirement.

## Command specifications and compliance

**Under assessment** means the project has yet to confirm the command’s supported behavior against its proposed reference. All existing commands have this status. Where a comparison has been run, the row gives the invocation and observed result. A command can have several rows when options have different references or evidence.

The inventory includes [registered commands](../src/commands/mod.rs), [builtins](../src/builtins/mod.rs), and [commands the shell executes directly](../src/exec.rs). The observations below compare standard output, standard error, and exit status from `strands-shell -c` on Linux ARM64 at [`91ce271`](https://github.com/strands-agents/shell/commit/91ce2713903230da83533a2c1c259e368abab889), using the `C` locale. The macOS results for those specific invocations are still open.

| Command | Behavior or invocation | Proposed reference | Assessment |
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
| `jq` | `jq -r .name` with `{"name":"Ada"}` on standard input | [jq 1.8.1](https://github.com/jqlang/jq/releases/tag/jq-1.8.1) | Under assessment. Printed `Ada` and exited 0, matching upstream. [Recorded examples](../tests/differential/cases/jq_basic.sh) |
| `jq` | `jq .name` with `{}` on standard input | [jq 1.8.1](https://github.com/jqlang/jq/releases/tag/jq-1.8.1) | Under assessment. Matched: printed `null` and exited 0. |
| `jq` | `jq -c '[.[] \| select(. > 1)]'` with `[1,2,3]` on standard input | [jq 1.8.1](https://github.com/jqlang/jq/releases/tag/jq-1.8.1) | Under assessment. Matched: printed `[2,3]` and exited 0. |
| `jq` | `jq -ne false` | [jq 1.8.1](https://github.com/jqlang/jq/releases/tag/jq-1.8.1) | Under assessment. Matched: printed `false` and exited 1. |
| `jq` | `jq .` with `not json` on standard input | [jq 1.8.1](https://github.com/jqlang/jq/releases/tag/jq-1.8.1) | Under assessment. Both left standard output empty, reported a parse error, and exited 5. The diagnostic wording differs. |
| `jq` | `jq --version` | [jq 1.8.1](https://github.com/jqlang/jq/releases/tag/jq-1.8.1) | Under assessment. Shell rejected the option and exited 1. Upstream printed `jq-1.8.1` and exited 0. Support for the option is open. |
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
| `readlink` | `readlink link` after `ln -s dest link`, with `dest` absent | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/readlink.html) | Under assessment. Printed `dest` followed by a newline and exited 0, as POSIX requires. [Integration tests](../tests/shell_integration.rs) |
| `readlink` | `readlink -n link` with the same symbolic link | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/readlink.html) | Under assessment. Matched: printed `dest` without a newline and exited 0. |
| `readlink` | `readlink plain` after `touch plain` | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/readlink.html) | Under assessment. Matched: left standard output empty, wrote a diagnostic to standard error, and exited 1. GNU 8.32 failed silently. |
| `readlink` | `readlink -f /tmp/absent` with the final component missing | [GNU Coreutils 8.32](https://github.com/coreutils/coreutils/tree/v8.32) | Under assessment. Matched: printed `/tmp/absent` and exited 0. |
| `readlink` | `readlink -e /tmp/absent` with the final component missing | [GNU Coreutils 8.32](https://github.com/coreutils/coreutils/tree/v8.32) | Under assessment. Matched: produced no output and exited 1. |
| `readlink` | `readlink -m /tmp/no-dir/leaf` with `no-dir` absent | [GNU Coreutils 8.32](https://github.com/coreutils/coreutils/tree/v8.32) | Under assessment. Matched: printed `/tmp/no-dir/leaf` and exited 0. |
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

## Choosing and updating a reference

1. **Prefer a portable specification.** Use the [POSIX.1-2024 utility page](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/contents.html) for the operands, options, output, and exit status it defines. Use the shell-language chapter for shell grammar and special builtins. The edition matters because the commands and options a standard covers can change between editions.
2. **Name the upstream tool for additional behavior.** If POSIX leaves an operation unspecified or an option comes from another implementation, identify the tool and version that scripts should be able to rely on. GNU Coreutils is one implementation. Other tools have their own releases. Where Shell defines a behavior, describe it here and link the relevant test. The [test guide](../tests/differential/README.md) identifies the versions used to record existing comparisons.
3. **Use one target across hosts by default.** A script that runs inside Strands Shell should be able to rely on the same supported options on macOS and Linux. The host’s installed utility can help investigate a difference. It becomes the reference only if the project deliberately promises that implementation’s behavior. When an operation must vary by host, record the affected option, the reason, the expected result on each platform, and a test for each. Where the standard permits variation, check the property it guarantees.
4. **Record evidence at the scope tested.** For each assessed invocation, record the Shell revision, reference version, platform, inputs, expected result, and observed difference. Include effects on files or shell state where they matter. [Continuous integration](../.github/workflows/ci.yml) runs the Rust suite on macOS, Linux, and Windows. The [comparison tests](../tests/differential.rs) run Shell against expected results recorded on Linux. A passing macOS run covers the cases and comparison rules it exercised.
5. **Review reference changes explicitly.** Update the command’s row when adding an option, adopting a new edition, or accepting a difference. Explain which scripts would observe the change and update the corresponding comparison case. Keep the command under assessment while its required behavior or platform coverage remains open.
