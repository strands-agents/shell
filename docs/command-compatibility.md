# Command behaviors

Strands Shell aims to give scripts the same command behavior on macOS and Linux. Each row names the reference that defines the expected behavior for its supported operations.

## Command specifications and compliance

All commands are **Under assessment**. An empty Notes cell means no deviation is documented.

| Command | Behavior | Reference | Notes |
| --- | --- | --- | --- |
| `.` | Run a file in the current shell. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_19) |  |
| `:` | Return success. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_17) |  |
| `[` | Evaluate a conditional expression. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/test.html) |  |
| `alias` | Define or display command aliases. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/alias.html) |  |
| `base64` | Encode or decode data in Base64. | [GNU Coreutils 8.32](https://github.com/coreutils/coreutils/tree/v8.32) |  |
| `basename` | Extract the last component of a path. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/basename.html) |  |
| `break` | Leave a loop. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_16) |  |
| `builtin` | Invoke a shell builtin by name. | [Bash 5.2.15](https://sources.debian.org/src/bash/5.2.15-2/builtins/builtin.def/) |  |
| `cat` | Copy file contents to standard output. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/cat.html) | **Deviations**<br>Treats a `-` operand as a filename instead of reading standard input. [Test](../tests/differential/cases/cat_multiple_files.sh) |
| `cd` | Change the working directory. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/cd.html) |  |
| `chmod` | Change file permission bits. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/chmod.html) |  |
| `comm` | Compare two sorted files line by line. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/comm.html) for `-1`, `-2`, `-3`.<br>[GNU Coreutils 8.32](https://github.com/coreutils/coreutils/tree/v8.32) for `--check-order`, `--nocheck-order`, `--output-delimiter`. | **Deviations**<br>`--total` and `-z` are not supported. A repeated `--output-delimiter` uses the last value instead of failing with `multiple output delimiters specified`. |
| `command` | Look up or invoke a command. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/command.html) |  |
| `continue` | Begin the next loop iteration. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_18) |  |
| `cp` | Copy files or directories. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/cp.html) |  |
| `curl` | Send a request under Shell’s network and credential policies. | [curl (version open)](https://curl.se/docs/manpage.html) + [Shell network and credential policies](../README.md#security-model) | **Deviations**<br>When Shell injects a credential, `curl` sets `Accept-Encoding: identity` and removes `TE`, `Range`, and `If-Range` on every hop. A server can therefore return the full file. Shell rejects partial bodies and bodies with unsupported encodings. Header-only responses can still describe an encoded representation. If Shell filters a header or body, it writes one notice to standard error, including with `-s` or `-o`. A saved file then contains the filtered bytes. |
| `cut` | Select fields or portions of each input line. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/cut.html) |  |
| `date` | Print a date and time. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/date.html) |  |
| `dirname` | Print the directory portion of a path. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/dirname.html) |  |
| `du` | Summarize the space used by files and directories. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/du.html) for `-a`, `-k`, `-s`.<br>[GNU Coreutils 8.32](https://github.com/coreutils/coreutils/tree/v8.32) for `-b`, `-c`, `-d`/`--max-depth`, `-h`, `--apparent-size` and the long forms. | **Deviations**<br>Sizes are always apparent sizes, as with GNU `du --apparent-size`: a file counts its length in bytes, rounded up to 1K blocks only when printed. GNU without `--apparent-size` counts allocated disk blocks, so default totals differ. A directory counts 0 bytes in the virtual filesystem; in a direct bind it counts its host size, as GNU `--apparent-size` does.<br>Hard links in a direct bind are counted once per link instead of once per file, and an operand inside an earlier operand (`du . sub`) is listed and counted again instead of skipped. Entries are listed in name order instead of directory order.<br>`-H`, `-L`, `-x`, `-B`, `-m`, `-l`, `-P`, `-S`, `-t`, `-0`, `--si`, `--inodes`, `--time`, `--exclude`, `-X`, `--files0-from`, `--version` and long option abbreviations such as `--max-dep` are not supported. [Test](../tests/differential/cases/du_apparent_file_sizes.sh) |
| `echo` | Print arguments. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/echo.html) |  |
| `env` | Display the environment or run a command in a modified environment. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/env.html) |  |
| `eval` | Interpret arguments as shell code. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_20) |  |
| `exec` | Apply redirections or transfer control to a command. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_21) |  |
| `exit` | Exit the current shell. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_22) |  |
| `export` | Mark variables for inclusion in child environments. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_23) |  |
| `false` | Return failure. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/false.html) |  |
| `find` | Visit files and evaluate a search expression. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/find.html) | **Deviations**<br>Silently skips a missing starting path and exits 0. [Test](../tests/differential/cases/find_missing_start.sh) |
| `fold` | Wrap input lines to a width. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/fold.html) for `-b`, `-s`, `-w`.<br>[GNU Coreutils 8.32](https://github.com/coreutils/coreutils/tree/v8.32) for `--bytes`, `--spaces`, `--width` and the obsolete `-N` width. | **Deviations**<br>Counts the display width of UTF-8 characters (two columns for most CJK, none for a combining mark) and never splits a character, even with `-b`. GNU 8.32 counts and splits bytes.<br>`--version` and long option abbreviations such as `--wid` are not supported, and a width with leading blanks such as `-w ' 3'` is rejected. [Test](../tests/differential/cases/fold_width_and_spaces.sh) |
| `getopts` | Read command options from positional parameters. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/getopts.html) |  |
| `grep` | Select lines that match a pattern. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/grep.html). Reference open for extensions such as `-r`, `-R`, and `--recursive`. | **Deviations**<br>Uses extended pattern syntax where POSIX expects a basic regular expression. For example, `grep 'a+'` matches `aa`. |
| `hash` | Inspect or manage command lookup information. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/hash.html) |  |
| `head` | Print the beginning of input. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/head.html) |  |
| `hostname` | Print the host name. | [Debian hostname 3.23](https://sources.debian.org/src/hostname/3.23/) | **Deviations**<br>Prints `$HOSTNAME` when it is set and non-empty, otherwise the kernel's node name; never reads the real host's name. Accepts only `-h`/`--help`: setting the name and options such as `-s` and `-f` are rejected. |
| `id` | Print user and group identifiers. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/id.html) |  |
| `jq` | Filter JSON data. | [jq 1.8.1](https://github.com/jqlang/jq/releases/tag/jq-1.8.1) | **Deviations**<br>`--version` exits 1 instead of printing `jq-1.8.1` and exiting 0.<br>Invalid JSON produces different error text. |
| `lash` | Run a script or command string with the [Shell interpreter](../src/exec.rs). | [Shell interpreter](../src/exec.rs). See `sh` for shared language behavior. |  |
| `ln` | Create a link. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/ln.html) |  |
| `local` | Declare a function-local variable. | [Bash 5.2.15](https://sources.debian.org/src/bash/5.2.15-2/builtins/declare.def/) | **Deviations**<br>A declaration without an assignment inherits the outer variable’s value. [Test](../tests/differential/cases/local_without_value.sh) |
| `ls` | List directory entries. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/ls.html) |  |
| `lua` | Run Lua code in Shell’s embedded interpreter. | [Lua 5.4](https://www.lua.org/manual/5.4/) + [Shell libraries](../src/builtins/lua.rs) |  |
| `md5sum` | Compute or check MD5 message digests. | [GNU Coreutils 8.32](https://github.com/coreutils/coreutils/tree/v8.32) | **Deviations**<br>Rejects `--tag`, and `-c` doesn’t read BSD-style `MD5 (name) = digest` lines.<br>As in 8.32, `-c` doesn’t strip a trailing `\r`, so a checksum list with CRLF line endings reports `FAILED open or read`. |
| `mkdir` | Create directories. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/mkdir.html) |  |
| `mktemp` | Create a temporary file or directory. | [GNU Coreutils 8.32](https://github.com/coreutils/coreutils/tree/v8.32) |  |
| `mv` | Move or rename a file. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/mv.html) |  |
| `nl` | Number lines of files. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/nl.html) for `-b`, `-n`, `-w`, `-s`. | **Deviations**<br>Lines of `\:`, `\:\:` or `\:\:\:` are numbered as body lines instead of starting a new section.<br>`-b pBRE` and the options `-d`, `-f`, `-h`, `-i`, `-l`, `-p`, `-v` are not supported. |
| `paste` | Merge corresponding or subsequent lines of files. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/paste.html) | **Deviations**<br>With `-s`, a missing input file stops the command before it prints any output, so readable files on either side of it print nothing. |
| `printf` | Format and print arguments. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/printf.html) |  |
| `pwd` | Print the working directory. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/pwd.html) |  |
| `read` | Read input into shell variables. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/read.html) | **Deviations**<br>Preserves backslashes even when `-r` is absent. [Test](../tests/differential/cases/read_raw_backslash.sh) |
| `readlink` | Read a symbolic link or resolve a path. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/readlink.html) for reading a link, including `-n`.<br>[GNU Coreutils 8.32](https://github.com/coreutils/coreutils/tree/v8.32) for `-f`, `-e`, `-m`. |  |
| `readonly` | Mark variables as read-only. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_24) |  |
| `return` | Return from a function or sourced file. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_25) |  |
| `rev` | Reverse each input line. | [util-linux 2.37.4](https://github.com/util-linux/util-linux/blob/v2.37.4/text-utils/rev.c) |  |
| `rm` | Remove files or directories. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/rm.html) |  |
| `rmdir` | Remove empty directories. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/rmdir.html) |  |
| `sed` | Apply editing commands to input lines. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/sed.html) | **Deviations**<br>`s/a/b/2` replaces the first match instead of the second. [Test](../tests/differential/cases/sed_global_and_delimiter.sh) |
| `seq` | Print a sequence of numbers. | [GNU Coreutils 8.32](https://github.com/coreutils/coreutils/tree/v8.32) for `-f`, `-s`, `-w`. | **Deviations**<br>Exponent, hexadecimal, `inf` and `nan` operands are rejected, as are integers beyond 128 bits. With `-f`, values go through a 64-bit float, so they round past about 16 significant digits. `seq -0 1` prints `0` instead of `-0`. Long option abbreviations such as `--sep` and `--version` are not supported. [Test](../tests/differential/cases/seq_forms.sh) |
| `set` | Inspect or change shell options and positional parameters. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_26) |  |
| `sh` | Run a script or command string with the [Shell interpreter](../src/exec.rs). | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/sh.html) | **Deviations**<br>[Bracket patterns](../tests/differential/cases/glob_question_and_class.sh) such as `[ab]1` stay literal.<br>Regular builtins such as `cd` take precedence over [functions with the same name](../tests/differential/cases/function_shadows_builtin.sh).<br>In a [here-document](../tests/differential/cases/heredoc_quoted_delimiter_variants.sh), `<<"EOT"` can swallow later commands, and `<<E\OT` can expand variables in the body. |
| `sha256sum` | Compute or check SHA-256 message digests. | [GNU Coreutils 8.32](https://github.com/coreutils/coreutils/tree/v8.32) | **Deviations**<br>Rejects `--tag`, and `-c` doesn’t read BSD-style `SHA256 (name) = digest` lines.<br>As in 8.32, `-c` doesn’t strip a trailing `\r`, so a checksum list with CRLF line endings reports `FAILED open or read`. |
| `shift` | Shift positional parameters. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_27) |  |
| `shopt` | Inspect or change Bash-style shell options. | [Bash 5.2.15](https://sources.debian.org/src/bash/5.2.15-2/builtins/shopt.def/) |  |
| `sleep` | Wait for a duration. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/sleep.html) |  |
| `sort` | Sort input lines. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/sort.html) | **Deviations**<br>`-n` treats a field such as `10 x` as zero instead of using its numeric prefix. [Test](../tests/differential/cases/sort_numeric_prefix.sh) |
| `source` | Run a file in the current shell. | [Bash 5.2.15](https://sources.debian.org/src/bash/5.2.15-2/builtins/source.def/) |  |
| `tac` | Write files in reverse record order. | [GNU Coreutils 8.32](https://github.com/coreutils/coreutils/tree/v8.32) for `-b`, `-s`. | **Deviations**<br>`-r` (regex separator) and `--version` are not supported, nor are long option abbreviations such as `--sep`. A `-s` value that is not valid UTF-8 reaches the command as U+FFFD. [Test](../tests/differential/cases/tac_files_and_separators.sh) |
| `tail` | Print the end of input. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/tail.html) | **Deviations**<br>Rejects `-c`, which selects a byte count. [Test](../tests/differential/cases/head_tail_bytes.sh) |
| `tee` | Copy input to standard output and files. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/tee.html) |  |
| `test` | Evaluate a conditional expression. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/test.html) |  |
| `touch` | Update file timestamps or create a file. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/touch.html) |  |
| `tr` | Translate or delete characters. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/tr.html) |  |
| `trap` | Specify shell actions for signals or events. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_29) |  |
| `tree` | List directory contents as an indented tree. | [tree 1.8.0](https://manpages.debian.org/bullseye/tree/tree.1.en.html) for `-a`, `-d`, `-f`, `-I`, `-L`, `--noreport`. | **Deviations**<br>Other tree options, such as `--dirsfirst`, `-F`, `-h`, `-P` and `-i`, are not supported and fail with `invalid option`. Entries are sorted by byte value, as tree does in the C locale, instead of by the locale collation order. `-I` may be repeated and every pattern applies, as in tree 2.x; tree 1.8.0 keeps only the last `-I`. Control characters in names, such as a newline, are printed as is instead of being escaped as `\012`. `--help` prints a shorter usage text. [Test](../tests/shell_integration.rs) |
| `true` | Return success. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/true.html) |  |
| `type` | Describe how the shell resolves a command name. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/type.html) |  |
| `umask` | Inspect or set the file creation mask. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/umask.html) |  |
| `unalias` | Remove aliases. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/unalias.html) |  |
| `uname` | Print system identification information. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/uname.html) |  |
| `uniq` | Process adjacent repeated lines. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/uniq.html) |  |
| `unset` | Remove a shell variable or function. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html#tag_19_30) |  |
| `wait` | Wait for background work. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/wait.html) |  |
| `wc` | Count lines, words, or bytes. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/wc.html) | **Deviations**<br>Pads a single count from standard input to seven columns. [Test](../tests/differential/cases/wc_counts.sh) |
| `which` | Locate commands using Shell’s lookup rules. | [Shell command lookup](../src/builtins/which.rs) |  |
| `whoami` | Print the effective username. | [GNU Coreutils 8.32](https://github.com/coreutils/coreutils/tree/v8.32) |  |
| `xargs` | Build command invocations from input. | [POSIX.1-2024](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/xargs.html) |  |
| `yes` | Repeatedly print a line until the reader goes away. | [GNU Coreutils 8.32](https://github.com/coreutils/coreutils/tree/v8.32) | **Deviations**<br>`--version` and long option abbreviations such as `--he` are not supported, and `--help=x` prints the help instead of failing. When the reader closes the pipe, `yes` exits with status 1 instead of being killed by `SIGPIPE` (status 141). `yes` also stops at the shell's execution timeout. [Test](../tests/differential/cases/yes_into_head.sh) |

## Choosing and updating a reference

1. Prefer [POSIX.1-2024 (Issue 8)](https://pubs.opengroup.org/onlinepubs/9799919799/), the Portable Operating System Interface standard. It defines portable behavior for scripts. Link to the utility or shell-language section that covers the operation.
2. If POSIX leaves behavior open, name the upstream tool and release that scripts should follow. When options use different references, list the options beside each reference in the same row. For behavior specific to Strands Shell, link its definition or tests.
3. Use the same reference on macOS and Linux. If an operation must differ by host, record the affected platform, reason, and observable difference under **Deviations** in its Notes cell.
4. When a change introduces or fixes a deviation, update the row and its tests together. The [comparison tests](../tests/differential/README.md) record output from specific tool versions. When adding or removing a `known-difference` marker, check the row’s reference before changing Notes. If the reference and the recorded tool disagree, test the reference behavior separately.
