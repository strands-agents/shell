use std::cell::RefCell;
use std::pin::Pin;
use std::sync::Arc;

use bytes::Bytes;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::builtins;
use crate::command_fallback;
use crate::commands;
use crate::io::{CURRENT_KERNEL, CURRENT_PROCESS};
use crate::os::{
    self, CommandRequest, DirEntry, FdReader, Kernel, OpenFlags, Process, STDERR, STDIN, STDOUT,
    TakenFd,
};
use crate::parser::{self, CondTerm, Connector, Item, Redirect, Word, WordPart};

/// How deeply an arithmetic, `[[ ]]`, `test` or `find` expression may be nested.
pub(crate) const MAX_EXPRESSION_NESTING: usize = 32;

/// Foreground tasks that abort on drop when the kernel has a command fallback or the
/// process is a background job.
struct ForegroundTasks {
    handles: Option<Vec<tokio::task::AbortHandle>>,
    concurrent_stderr: bool,
}

impl ForegroundTasks {
    fn new(os: &dyn Kernel, proc: &Process) -> Self {
        let concurrent_stderr = os.command_fallback().is_some();
        Self {
            handles: (concurrent_stderr || proc.in_background_job).then(Vec::new),
            concurrent_stderr,
        }
    }

    fn concurrent_stderr(&self) -> bool {
        self.concurrent_stderr
    }

    fn own<T>(&mut self, handle: &tokio::task::JoinHandle<T>) {
        if let Some(handles) = &mut self.handles {
            handles.push(handle.abort_handle());
        }
    }
}

impl Drop for ForegroundTasks {
    fn drop(&mut self) {
        for handle in self.handles.iter().flatten() {
            handle.abort();
        }
    }
}

/// Signals for break/continue/exit control flow.
#[derive(Debug)]
enum ControlFlow {
    Break(i32),
    Continue(i32),
    Return(i32),
    Exit(i32),
}

/// Whether the innermost loop runs its next iteration after `control`, or the control flow
/// that leaves it.
fn loop_control(control: ControlFlow) -> Result<bool, ControlFlow> {
    match control {
        ControlFlow::Break(n) if n > 1 => Err(ControlFlow::Break(n - 1)),
        ControlFlow::Break(_) => Ok(false),
        ControlFlow::Continue(n) if n > 1 => Err(ControlFlow::Continue(n - 1)),
        ControlFlow::Continue(_) => Ok(true),
        other => Err(other),
    }
}

fn is_special(name: &str) -> bool {
    matches!(
        name,
        "break"
            | "continue"
            | "exit"
            | "return"
            | "eval"
            | "exec"
            | "."
            | ":"
            | "set"
            | "shift"
            | "export"
            | "readonly"
            | "trap"
            | "unset"
    )
}

async fn find_in_path(os: &dyn Kernel, proc: &Process, name: &str) -> Option<String> {
    find_all_in_path(os, proc, name, false)
        .await
        .into_iter()
        .next()
}

/// Every executable named `name` in PATH order, stopping at the first unless `all`.
pub(crate) async fn find_all_in_path(
    os: &dyn Kernel,
    proc: &Process,
    name: &str,
    all: bool,
) -> Vec<String> {
    let mut found = Vec::new();
    let Some(path_var) = proc.env.get("PATH") else {
        return found;
    };
    for dir in path_var.split(':') {
        let full = if dir.is_empty() {
            format!("./{name}")
        } else {
            format!("{dir}/{name}")
        };
        if os.is_executable(proc, &full).await {
            found.push(full);
            if !all {
                break;
            }
        }
    }
    found
}

/// What `command -v` finds for a name.
pub(crate) enum CommandLookup {
    /// A builtin, a registered command, or a name the command fallback serves.
    Builtin,
    /// A shell function.
    Function,
    /// An executable file, from the hash table or a PATH search.
    Path(String),
}

/// Resolve `name` as `command -v` does: builtins and registered commands, then
/// functions, then the hash table, then PATH. With `functions` false, shell
/// functions are not consulted, as for `which`, which locates commands only.
/// A name containing `/` is a path and is found only when it is executable.
pub(crate) async fn lookup_command(
    os: &dyn Kernel,
    proc: &Process,
    name: &str,
    functions: bool,
) -> Option<CommandLookup> {
    if name.contains('/') {
        return os
            .is_executable(proc, name)
            .await
            .then(|| CommandLookup::Path(name.to_string()));
    }
    let function = functions && proc.get_function(name).is_some();
    if is_special(name)
        || crate::builtins::lookup(name).is_some()
        || crate::commands::lookup(name).is_some()
        || (!function && command_fallback::serves(os, name))
    {
        return Some(CommandLookup::Builtin);
    }
    if function {
        return Some(CommandLookup::Function);
    }
    if let Some(path) = proc.hash_table.get(name) {
        return Some(CommandLookup::Path(path.clone()));
    }
    find_in_path(os, proc, name).await.map(CommandLookup::Path)
}

/// Resolve an executable path to either a multicall command name or a shebang interpreter + script.
enum ExecTarget {
    /// Multicall: the invocation basename maps to a builtin/command
    Multicall(String),
    /// Shebang: interpreter args + script path
    Shebang(Vec<String>),
}

async fn resolve_executable(
    os: &dyn Kernel,
    proc: &Process,
    name: &str,
) -> Option<(String, ExecTarget)> {
    // Find the file
    let found = if name.contains('/') {
        if os.is_executable(proc, name).await {
            Some(name.to_string())
        } else {
            None
        }
    } else {
        find_in_path(os, proc, name).await
    }?;

    // Resolve symlinks to get the real path
    let canonical = os.canonicalize(proc, &found).await.ok()?;
    let canon_str = canonical.to_string_lossy();

    // Check for multicall binary (lash)
    if canon_str.ends_with("/lash") {
        let basename = found.rsplit('/').next().unwrap_or(&found).to_string();
        return Some((found, ExecTarget::Multicall(basename)));
    }

    // Read first line to check for shebang
    let mut child = proc.fork();
    let fd = os.open(&mut child, &found, OpenFlags::read()).await.ok()?;
    let mut reader = child.take_reader(fd).ok()?;
    let mut buf = [0u8; 256];
    let n = reader.read(&mut buf).await.ok()?;
    if n >= 2 && buf[0] == b'#' && buf[1] == b'!' {
        let line_end = buf[..n].iter().position(|&b| b == b'\n').unwrap_or(n);
        let shebang = std::str::from_utf8(&buf[2..line_end]).ok()?.trim();
        let mut parts: Vec<String> = shebang.split_whitespace().map(String::from).collect();
        if parts.is_empty() {
            return None;
        }
        parts.push(found.clone());
        return Some((found, ExecTarget::Shebang(parts)));
    }

    None
}

/// Read a script file and execute it via execute_sourced in a child context.
/// `sh -c command_string [command_name [argument...]]` runs the string instead,
/// with `$0` defaulting to the invoked name (`proc.arg0`).
async fn run_script(
    os: Arc<dyn Kernel>,
    proc: &mut Process,
    script_path: &str,
    args: &[String],
) -> i32 {
    if script_path == "-c" {
        // A single `--` ends the options, as in `sh -c -- 'cmd'`.
        let args = args.strip_prefix(&["--".to_string()]).unwrap_or(args);
        let Some((command, rest)) = args.split_first() else {
            proc.err_msg(&format!("{}: -c: option requires an argument", proc.arg0));
            return 2;
        };
        let (arg0, args) = match rest.split_first() {
            Some((name, args)) => (name.clone(), args),
            None => (proc.arg0.clone(), rest),
        };
        return run_sourced(os, proc, command, "-c", arg0, args).await;
    }
    // A single `--` ends the options, as in `sh -- script`; what follows is a
    // path even when it starts with `-`.
    let (script_path, args, after_dashdash) = match (script_path, args.split_first()) {
        ("--", Some((path, rest))) => (path.as_str(), rest, true),
        _ => (script_path, args, false),
    };
    if !after_dashdash && script_path.starts_with('-') {
        // An option is not a script path, so `sh --help` is not looked up as a file.
        proc.err_msg(&format!(
            "{}: {script_path}: option not supported; use sh FILE or sh -c CMD, with set -e/-x inside",
            proc.arg0
        ));
        return 2;
    }
    let fd = match os.open(proc, script_path, OpenFlags::read()).await {
        Ok(fd) => fd,
        Err(e) => {
            proc.err_msg(&format!("strands-shell: {script_path}: {e}"));
            return 126;
        }
    };
    let mut reader = match proc.take_reader(fd) {
        Ok(r) => r,
        Err(e) => {
            proc.err_msg(&format!("strands-shell: {script_path}: {e}"));
            return 126;
        }
    };
    let content = match os::read_to_string_limited(&mut reader, proc.max_output).await {
        Ok(s) => s,
        Err(e) => {
            proc.err_msg(&format!("strands-shell: {script_path}: {e}"));
            return 126;
        }
    };
    run_sourced(
        os,
        proc,
        &content,
        script_path,
        script_path.to_string(),
        args,
    )
    .await
}

/// Run `content` with `$0` and the positional parameters set, restoring them after.
/// `origin` names the script (or `-c`) in parse errors.
async fn run_sourced(
    os: Arc<dyn Kernel>,
    proc: &mut Process,
    content: &str,
    origin: &str,
    arg0: String,
    args: &[String],
) -> i32 {
    let saved_args = std::mem::replace(&mut proc.args, args.to_vec());
    let saved_arg0 = std::mem::replace(&mut proc.arg0, arg0);
    proc.depth += 1;
    let (exit, _) = execute_source_file(os, proc, content, Some(origin)).await;
    proc.depth -= 1;
    proc.args = saved_args;
    proc.arg0 = saved_arg0;
    exit
}

/// Execute a full input line. `proc` is the shell's process — cd modifies it.
/// Returns (exit_code, should_exit).
pub async fn execute(os: Arc<dyn Kernel>, proc: &mut Process, input: &str) -> (i32, bool) {
    proc.pending_exit = false;
    proc.refused_array = false;
    let mut result = if proc.max_input > 0 && input.len() > proc.max_input {
        proc.err_msg("strands-shell: input too large");
        (1, false)
    } else if input.contains('\n') {
        execute_sourced(os.clone(), proc, input).await
    } else {
        execute_with_reader(os.clone(), proc, input, &mut |_| None).await
    };
    // An expansion error that no command has handled fails the run and must not reach the next one.
    if proc.depth == 0 && std::mem::take(&mut proc.nounset_error) {
        proc.last_exit = 2;
        result = (2, true);
    }
    // Run EXIT trap if one is set (only at top-level depth)
    if proc.depth == 0
        && let Some(cmd) = proc.traps.remove("EXIT")
    {
        let _ = Box::pin(execute_with_reader(os, proc, &cmd, &mut |_| None)).await;
        proc.nounset_error = false;
    }
    result
}

/// Execute and capture all stdout/stderr output. Returns (exit_code, stdout, stderr).
pub async fn execute_capture(
    os: Arc<dyn Kernel>,
    proc: &mut Process,
    input: &str,
) -> (i32, String, String) {
    proc.capture = true;
    proc.captured_output.clear();
    proc.captured_stderr.clear();
    let (code, _) = execute(os, proc, input).await;
    proc.capture = false;
    let stdout = std::mem::take(&mut proc.captured_output);
    let stderr = std::mem::take(&mut proc.captured_stderr);
    (code, stdout, stderr)
}

/// Execute with a line reader for here-documents.
pub async fn execute_with_reader(
    os: Arc<dyn Kernel>,
    proc: &mut Process,
    input: &str,
    read_line: &mut dyn FnMut(&str) -> Option<String>,
) -> (i32, bool) {
    // Never carry a function's pending exit into a new top-level command.
    proc.pending_exit = false;
    proc.refused_array = false;
    if proc.max_input > 0 && input.len() > proc.max_input {
        proc.err_msg("strands-shell: input too large");
        return (1, false);
    }
    let command_line = match parser::parse_with_aliases(input, read_line, &proc.aliases) {
        Ok(p) => p,
        Err(e) => {
            proc.err_msg(&format!("strands-shell: {e}"));
            return (1, false);
        }
    };

    match execute_command_line_inner(os, proc, &command_line).await {
        Ok(code) => {
            proc.last_exit = code;
            (code, false)
        }
        Err(ControlFlow::Exit(code)) => {
            proc.last_exit = code;
            (code, true)
        }
        Err(ControlFlow::Return(code)) => {
            proc.last_exit = code;
            (code, false)
        }
        Err(_) => (proc.last_exit, false), // break/continue at top level = no-op
    }
}

/// Whether `line` ends in a backslash that joins it to the next line.
fn continues_line(line: &str) -> bool {
    line.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1
}

/// Execute sourced file content incrementally, so aliases defined by earlier
/// commands are visible when parsing later commands.
pub async fn execute_sourced(os: Arc<dyn Kernel>, proc: &mut Process, input: &str) -> (i32, bool) {
    execute_source_file(os, proc, input, None).await
}

/// [`execute_sourced`], naming `origin` and the line in a parse error.
async fn execute_source_file(
    os: Arc<dyn Kernel>,
    proc: &mut Process,
    input: &str,
    origin: Option<&str>,
) -> (i32, bool) {
    let mut last_code = 0i32;
    let mut accum = String::new();
    let mut last_err = String::new();
    let mut statement_line = 0;
    let lines: Vec<&str> = input.lines().collect();
    let mut i = 0;

    while i < lines.len() {
        if accum.is_empty() {
            accum = lines[i].to_string();
            statement_line = i + 1;
        } else {
            accum.push('\n');
            accum.push_str(lines[i]);
        }
        i += 1;

        let mut line_idx = i;
        let mut reader = |_delim: &str| -> Option<String> {
            if line_idx < lines.len() {
                let line = lines[line_idx].to_string();
                line_idx += 1;
                Some(line)
            } else {
                None
            }
        };

        match parser::parse_source(&accum, &mut reader, &proc.aliases, i < lines.len()) {
            Ok(cl) if line_idx == i && i < lines.len() && ends_with_and_or(&cl) => {}
            Ok(cl) => {
                i = line_idx; // advance past any lines consumed by heredoc
                accum.clear();
                last_err.clear();
                if cl.is_empty() {
                    continue;
                }
                match execute_command_line_inner(os.clone(), proc, &cl).await {
                    Ok(code) => {
                        proc.last_exit = code;
                        last_code = code;
                    }
                    Err(ControlFlow::Exit(code)) => {
                        proc.last_exit = code;
                        return (code, true);
                    }
                    Err(ControlFlow::Return(code)) => {
                        proc.last_exit = code;
                        return (code, false);
                    }
                    Err(_) => {
                        last_code = proc.last_exit;
                    }
                }
            }
            Err(e) if parser::is_definite_error(&e) && !continues_line(lines[i - 1]) => {
                let file = origin.map(|o| format!("{o}: ")).unwrap_or_default();
                proc.err_msg(&format!("strands-shell: {file}line {i}: {e}"));
                return (1, false);
            }
            Err(e) => {
                last_err = e;
                continue;
            }
        }
    }

    if !accum.is_empty() && !last_err.is_empty() {
        let at = origin
            .map(|o| format!("{o}: line {statement_line}: "))
            .unwrap_or_default();
        proc.err_msg(&format!("strands-shell: {at}{last_err}"));
        return (1, false);
    }

    (last_code, false)
}

/// Whether `cl` ends with `&&` or `||`, so its last command is on a later line.
fn ends_with_and_or(cl: &parser::CommandLine) -> bool {
    matches!(
        cl.last(),
        Some((_, Some(parser::Connector::And | parser::Connector::Or)))
    )
}

/// Expand a Word into a String using the current environment.
async fn expand_word(os: Arc<dyn Kernel>, proc: &mut Process, word: &Word) -> String {
    let mut result = String::new();
    if parser::is_array_literal(word) {
        refuse_array(proc);
        return result;
    }
    for part in word {
        expand_part(os.clone(), proc, part, &mut result).await;
    }
    result
}

/// A segment being built during word expansion. "$@" introduces split points
/// between segments; each segment is IFS-split independently.
struct Segment {
    buf: String,
    splittable: Vec<bool>, // parallel to buf bytes
    globbable: Vec<bool>,  // parallel to buf bytes — false = quoted (no glob)
    has_nonsplit: bool,
}

impl Segment {
    fn new() -> Self {
        Self {
            buf: String::new(),
            splittable: Vec::new(),
            globbable: Vec::new(),
            has_nonsplit: false,
        }
    }
    fn push(&mut self, s: &str, splittable: bool, globbable: bool) {
        self.buf.push_str(s);
        let new_len = self.buf.len();
        self.splittable.resize(new_len, splittable);
        self.globbable.resize(new_len, globbable);
        if !splittable {
            self.has_nonsplit = true;
        }
    }
}

/// Expand a word and perform IFS field splitting on unquoted expansion results.
/// Handles "$@" (separate fields per positional param) and "$*" (join with IFS[0]).
/// After IFS splitting, applies pathname globbing on unquoted metacharacters.
async fn expand_word_split(os: Arc<dyn Kernel>, proc: &mut Process, word: &Word) -> Vec<String> {
    let ifs = proc
        .env
        .get("IFS")
        .cloned()
        .unwrap_or_else(|| " \t\n".into());
    if parser::is_array_literal(word) {
        refuse_array(proc);
        return Vec::new();
    }
    let mut segments: Vec<Segment> = vec![Segment::new()];

    for part in word {
        expand_part_split(os.clone(), proc, part, &mut segments, &ifs, false).await;
    }

    let mut result = Vec::new();
    for seg in segments {
        let fields = ifs_split(seg, &ifs);
        for (f, pattern) in fields {
            match pattern {
                Some(pattern) if !pattern.split('/').any(has_class) => {
                    glob_expand(os.as_ref(), proc, f, &pattern, &mut result).await
                }
                _ => result.push(f),
            }
        }
    }
    result
}

/// Expand a single WordPart into segments, handling "$@" splitting.
/// `quoted` is true when inside a DoubleQuoted context.
fn expand_part_split<'a>(
    os: Arc<dyn Kernel>,
    proc: &'a mut Process,
    part: &'a WordPart,
    segments: &'a mut Vec<Segment>,
    ifs: &'a str,
    quoted: bool,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + 'a>> {
    Box::pin(async move {
        match part {
            WordPart::Literal(s) => {
                // Unquoted literals are globbable; quoted literals are not
                segments.last_mut().unwrap().push(s, false, !quoted);
            }
            WordPart::SingleQuoted(s) => {
                segments.last_mut().unwrap().push(s, false, false);
            }
            WordPart::Var(name) if name == "@" => {
                if quoted {
                    // "$@" — each arg becomes a separate segment
                    let args = proc.args.clone();
                    for (i, arg) in args.iter().enumerate() {
                        segments.last_mut().unwrap().push(arg, false, false);
                        if i + 1 < args.len() {
                            segments.push(Segment::new());
                        }
                    }
                } else {
                    // Unquoted $@ — each arg separate, but splittable
                    let args = proc.args.clone();
                    for (i, arg) in args.iter().enumerate() {
                        segments.last_mut().unwrap().push(arg, true, false);
                        if i + 1 < args.len() {
                            segments.push(Segment::new());
                        }
                    }
                }
            }
            WordPart::Var(name) if name == "*" => {
                if quoted {
                    // "$*" — join with IFS[0] (empty string if IFS is empty)
                    let sep = ifs.chars().next().map_or(String::new(), |c| c.to_string());
                    let joined = proc.args.join(&sep);
                    segments.last_mut().unwrap().push(&joined, false, false);
                } else {
                    // Unquoted $* — join with space, mark splittable
                    let joined = proc.args.join(" ");
                    segments.last_mut().unwrap().push(&joined, true, false);
                }
            }
            WordPart::Var(name) => {
                if check_nounset(proc, name) {
                    return;
                }
                if let Some(val) = resolve_var(proc, name) {
                    let splittable = !quoted;
                    segments.last_mut().unwrap().push(&val, splittable, false);
                }
            }
            WordPart::VarOp(name, op, word, colon) if op == "-" || op == "+" => {
                if quoted {
                    // A quoted expansion is one field even when it comes out empty.
                    segments.last_mut().unwrap().push("", false, false);
                }
                let val = resolve_var(proc, name);
                if uses_alternate_word(val.as_deref(), op, *colon) {
                    for p in word {
                        if !quoted && let WordPart::Literal(s) = p {
                            // Unquoted, the word's own text is split like an expansion.
                            segments.last_mut().unwrap().push(s, true, true);
                        } else {
                            expand_part_split(os.clone(), proc, p, segments, ifs, quoted).await;
                        }
                    }
                } else if op == "-"
                    && let Some(v) = val
                {
                    segments.last_mut().unwrap().push(&v, !quoted, false);
                }
            }
            WordPart::VarOp(..)
            | WordPart::Backtick(_)
            | WordPart::DollarParen(_)
            | WordPart::Arith(_) => {
                let mut tmp = String::new();
                expand_part(os, proc, part, &mut tmp).await;
                let splittable = !quoted;
                segments.last_mut().unwrap().push(&tmp, splittable, false);
            }
            WordPart::Tilde(_) => {
                let mut tmp = String::new();
                expand_part(os, proc, part, &mut tmp).await;
                segments.last_mut().unwrap().push(&tmp, false, false);
            }
            WordPart::DoubleQuoted(parts) => {
                // A quoted part makes a field even when it comes out empty, except
                // when it holds "$@", which makes no field when there are no args.
                if !parts
                    .iter()
                    .any(|p| matches!(p, WordPart::Var(n) if n == "@"))
                {
                    segments.last_mut().unwrap().push("", false, false);
                }
                for p in parts {
                    expand_part_split(os.clone(), proc, p, segments, ifs, true).await;
                }
            }
        }
    })
}

/// Whether `${name-word}` or `${name+word}` expands to `word` rather than to the value.
fn uses_alternate_word(val: Option<&str>, op: &str, colon: bool) -> bool {
    let is_unset_or_null = match val {
        None => true,
        Some(v) => colon && v.is_empty(),
    };
    is_unset_or_null == (op == "-")
}

/// The variable and value that `key=value` sets, where `key+=value` appends.
fn assignment(proc: &Process, key: String, value: String) -> (String, String) {
    match key.strip_suffix('+') {
        Some(base) => {
            let mut joined = proc.env.get(base).cloned().unwrap_or_default();
            joined.push_str(&value);
            (base.to_string(), joined)
        }
        None => (key, value),
    }
}

/// Arrays parse so that a function body holding one defines as in bash; running one is refused.
fn refuse_array(proc: &mut Process) {
    proc.err_msg("strands-shell: arrays are not supported");
    proc.refused_array = true;
    proc.nounset_error = true;
}

/// Perform IFS field splitting on a single segment. A field that holds an unquoted wildcard comes
/// with its pattern, where a backslash marks each quoted special character.
fn ifs_split(seg: Segment, ifs: &str) -> Vec<(String, Option<String>)> {
    let Segment {
        buf,
        splittable,
        globbable,
        has_nonsplit,
    } = seg;

    if buf.is_empty() {
        return if has_nonsplit {
            vec![(buf, None)]
        } else {
            vec![]
        };
    }

    let ifs_ws: Vec<char> = ifs.chars().filter(|c| " \t\n".contains(*c)).collect();
    let chars: Vec<char> = buf.chars().collect();
    let mut char_byte_offsets = Vec::with_capacity(chars.len());
    let mut byte_off = 0;
    for &ch in &chars {
        char_byte_offsets.push(byte_off);
        byte_off += ch.len_utf8();
    }

    let is_ifs = |ch: char| ifs.contains(ch);
    let is_ifs_ws = |ch: char| ifs_ws.contains(&ch);
    let is_splittable_at = |ci: usize| splittable[char_byte_offsets[ci]];
    // Text from an unquoted expansion also globs (e.g., $PAT where PAT="*.txt").
    let is_unquoted_at = |ci: usize| globbable[char_byte_offsets[ci]] || is_splittable_at(ci);

    let mut fields: Vec<(String, Option<String>)> = Vec::new();
    let mut current = String::new();
    let mut pattern = String::new();
    let mut i = 0;

    while i < chars.len() && is_splittable_at(i) && is_ifs_ws(chars[i]) {
        i += 1;
    }

    while i < chars.len() {
        if is_splittable_at(i) && is_ifs(chars[i]) {
            let pattern = std::mem::take(&mut pattern);
            fields.push((
                std::mem::take(&mut current),
                first_wildcard(&pattern).map(|_| pattern),
            ));
            while i < chars.len() && is_splittable_at(i) && is_ifs_ws(chars[i]) {
                i += 1;
            }
            if i < chars.len() && is_splittable_at(i) && !is_ifs_ws(chars[i]) && is_ifs(chars[i]) {
                i += 1;
                while i < chars.len() && is_splittable_at(i) && is_ifs_ws(chars[i]) {
                    i += 1;
                }
            }
        } else {
            current.push(chars[i]);
            if chars[i] == '\\' || (!is_unquoted_at(i) && "*?[]!^-:=".contains(chars[i])) {
                pattern.push('\\');
            }
            pattern.push(chars[i]);
            i += 1;
        }
    }

    if !current.is_empty() || fields.is_empty() {
        fields.push((current, first_wildcard(&pattern).map(|_| pattern)));
    }

    if fields.len() == 1 && fields[0].0.is_empty() && !has_nonsplit {
        return vec![];
    }

    fields
}

/// Byte index of the first unquoted wildcard in `pattern`. A `[` with no `]` after it is plain text.
fn first_wildcard(pattern: &str) -> Option<usize> {
    let mut chars = pattern.char_indices();
    while let Some((i, ch)) = chars.next() {
        match ch {
            '\\' => {
                chars.next();
            }
            '*' | '?' => return Some(i),
            '[' if pattern[i..].contains(']') => return Some(i),
            _ => {}
        }
    }
    None
}

/// Whether a bracket in `part` holds a class such as `[:digit:]`, which file names do not support.
fn has_class(part: &str) -> bool {
    let (p, mut i, mut first) = (part.as_bytes(), 0, 0);
    while i < p.len() {
        let next = p.get(i + 1).unwrap_or(&0);
        match p[i] {
            b'\\' => i += 1,
            b'[' if first == 0 => first = i + 1 + b"!^".contains(next) as usize,
            b'[' if b":=.".contains(next) => return true,
            b']' if i > first => first = 0,
            _ => {}
        }
        i += 1;
    }
    false
}

/// Drop the backslashes that mark quoted characters in a pattern.
fn unescape_pattern(pattern: &str) -> String {
    let mut text = String::new();
    let mut chars = pattern.chars();
    while let Some(ch) = chars.next() {
        text.extend(if ch == '\\' { chars.next() } else { Some(ch) });
    }
    text
}

/// Add the paths that match `pattern`, sorted, or `field` unchanged when there are none.
///
/// From the first wildcard on, every part of the pattern is looked up in the listing of its
/// folder, so a kernel that refuses to list a folder keeps its paths out. The kernel is asked
/// about a match itself only when the pattern ends in `/`. Folders are listed depth first, so only
/// the open ones are held in memory. Once a limit is reached the matches are dropped; the executor
/// reports it before it uses the words.
async fn glob_expand(
    os: &dyn Kernel,
    proc: &mut Process,
    field: String,
    pattern: &str,
    result: &mut Vec<String>,
) {
    let first = first_wildcard(pattern).unwrap_or(pattern.len());
    let start = pattern[..first].rfind('/').map_or(0, |i| i + 1);
    let parts: Vec<&str> = pattern[start..]
        .split('/')
        .filter(|p| !p.is_empty())
        .collect();
    let only_dirs = pattern.ends_with('/');
    let mut found = Vec::new();
    let mut refused: Vec<String> = Vec::new();
    let mut unlisted = Vec::new();
    // Open folders: path, entries left, and the index of the part that names an entry.
    let mut open: Vec<(String, std::vec::IntoIter<DirEntry>, usize)> = Vec::new();
    let mut next = Some((unescape_pattern(&pattern[..start]), 0));
    while let Some((mut path, at)) = next.take() {
        match parts.get(at) {
            Some(&part) => {
                let dir = if path.is_empty() { "." } else { &path };
                let entries = match os.list_dir(proc, dir).await {
                    // A listing leaves these two out.
                    Ok(_) if matches!(part, "." | "..") => vec![DirEntry {
                        name: part.to_string(),
                        is_dir: true,
                        is_file: false,
                    }],
                    Ok(entries) => entries,
                    // A folder that cannot be listed has no matches, as in bash.
                    Err(e) => {
                        if e.kind() == std::io::ErrorKind::PermissionDenied {
                            unlisted.push(path.clone());
                        }
                        Vec::new()
                    }
                };
                open.push((path, entries.into_iter(), at));
            }
            None if only_dirs => {
                path.push('/');
                match os.try_stat(proc, &path).await {
                    Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                        refused.push(path)
                    }
                    Ok(stat) if stat.is_dir => found.push(path),
                    // A file, or a link without a target.
                    _ => {}
                }
            }
            None => found.push(path),
        }
        while let Some((dir, entries, at)) = open.last_mut() {
            if proc.check_limits().is_some() {
                result.push(field);
                return;
            }
            let Some(entry) = entries.next() else {
                open.pop();
                continue;
            };
            let (part, last) = (parts[*at], *at + 1 == parts.len());
            if (last && !only_dirs || !entry.is_file)
                && (part.starts_with('.') || !entry.name.starts_with('.'))
                && glob_match_with(part.as_bytes(), entry.name.as_bytes(), true, Some(proc))
            {
                let slash = if last { "" } else { "/" };
                next = Some((format!("{dir}{}{slash}", entry.name), *at + 1));
                break;
            }
        }
    }
    // Folders that may not be listed are reported only when the word has a match, or a refused one.
    if !found.is_empty() || !refused.is_empty() {
        refused.append(&mut unlisted);
    }
    if !refused.is_empty() {
        refused.sort();
        let (n, plural) = (refused.len(), if refused.len() == 1 { "" } else { "s" });
        let names = refused[..n.min(3)].join(", ");
        proc.err_msg(&format!(
            "strands-shell: {field}: {n} path{plural} left out, permission denied ({names})"
        ));
    }
    if found.is_empty() {
        found.push(field);
    }
    found.sort();
    result.append(&mut found);
}

/// Pre-expand $-prefixed references in an arithmetic expression.
/// Bare variable names (without $) are left for ArithParser to resolve.
/// `nesting` is how many `$(( ))` enclose this one.
fn expand_arith_expr<'a>(
    os: Arc<dyn Kernel>,
    proc: &'a mut Process,
    expr: &'a str,
    nesting: usize,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = String> + 'a>> {
    Box::pin(async move {
        if nesting > MAX_EXPRESSION_NESTING {
            arith_too_deep(proc);
            return String::new();
        }
        let mut result = String::new();
        let mut chars = expr.chars().peekable();
        while let Some(&c) = chars.peek() {
            if c == '$' {
                chars.next();
                match chars.peek() {
                    Some(&'(') => {
                        chars.next();
                        if chars.peek() == Some(&'(') {
                            // Nested $(( )) — collect and recursively expand
                            chars.next();
                            let mut depth = 1u32;
                            let mut inner = String::new();
                            loop {
                                match chars.next() {
                                    Some('(') if chars.peek() == Some(&'(') => {
                                        chars.next();
                                        depth += 1;
                                        inner.push_str("((");
                                    }
                                    Some(')') if chars.peek() == Some(&')') => {
                                        chars.next();
                                        depth -= 1;
                                        if depth == 0 {
                                            break;
                                        }
                                        inner.push_str("))");
                                    }
                                    Some(ch) => inner.push(ch),
                                    None => break,
                                }
                            }
                            let expanded =
                                expand_arith_expr(os.clone(), proc, &inner, nesting + 1).await;
                            let val = eval_arith(proc, &expanded);
                            result.push_str(&val.to_string());
                        } else {
                            // $(...) command substitution
                            let mut depth = 1u32;
                            let mut cmd = String::new();
                            loop {
                                match chars.next() {
                                    Some('(') => {
                                        depth += 1;
                                        cmd.push('(');
                                    }
                                    Some(')') => {
                                        depth -= 1;
                                        if depth == 0 {
                                            break;
                                        }
                                        cmd.push(')');
                                    }
                                    Some(ch) => cmd.push(ch),
                                    None => break,
                                }
                            }
                            let output = capture_output(os.clone(), proc, &cmd).await;
                            result.push_str(output.trim());
                        }
                    }
                    Some(&'{') => {
                        chars.next();
                        let mut name = String::new();
                        for ch in chars.by_ref() {
                            if ch == '}' {
                                break;
                            }
                            name.push(ch);
                        }
                        if let Some(val) = resolve_var(proc, &name) {
                            result.push_str(&val);
                        }
                    }
                    Some(&c2)
                        if c2.is_ascii_digit()
                            || c2 == '?'
                            || c2 == '#'
                            || c2 == '$'
                            || c2 == '!'
                            || c2 == '@'
                            || c2 == '*'
                            || c2 == '-' =>
                    {
                        chars.next();
                        let name = String::from(c2);
                        if let Some(val) = resolve_var(proc, &name) {
                            result.push_str(&val);
                        }
                    }
                    Some(&c2) if c2.is_ascii_alphabetic() || c2 == '_' => {
                        let mut name = String::new();
                        while let Some(&ch) = chars.peek() {
                            if ch.is_ascii_alphanumeric() || ch == '_' {
                                name.push(ch);
                                chars.next();
                            } else {
                                break;
                            }
                        }
                        if let Some(val) = resolve_var(proc, &name) {
                            result.push_str(&val);
                        }
                    }
                    _ => {
                        result.push('$');
                    }
                }
            } else {
                result.push(c);
                chars.next();
            }
        }
        result
    })
}

/// Report arithmetic nested too deeply, once, and fail the expansion.
fn arith_too_deep(proc: &mut Process) {
    if !proc.nounset_error {
        proc.err_msg("strands-shell: arithmetic: nesting too deep");
        proc.nounset_error = true;
    }
}

/// Arithmetic expression evaluator for $((expr)).
/// Supports: + - * / % ** parentheses, comparison, bitwise, logical, ternary,
/// assignment operators, comma. Bare variable names resolve to their integer value.
fn eval_arith(proc: &mut Process, expr: &str) -> i64 {
    let mut p = ArithParser::new(expr, proc);

    p.comma()
}

struct ArithParser<'a> {
    chars: Vec<char>,
    pos: usize,
    depth: usize,
    proc: &'a mut Process,
}

impl<'a> ArithParser<'a> {
    fn new(expr: &str, proc: &'a mut Process) -> Self {
        Self {
            chars: expr.chars().collect(),
            pos: 0,
            depth: 0,
            proc,
        }
    }

    /// Run `f` one level deeper. At the limit, report it and skip the rest of the expression.
    fn nested(&mut self, f: fn(&mut Self) -> i64) -> i64 {
        if self.depth == MAX_EXPRESSION_NESTING {
            arith_too_deep(self.proc);
            self.pos = self.chars.len();
            return 0;
        }
        self.depth += 1;
        let val = f(self);
        self.depth -= 1;
        val
    }

    fn skip_ws(&mut self) {
        while self.pos < self.chars.len() && self.chars[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<char> {
        self.skip_ws();
        self.chars.get(self.pos).copied()
    }

    fn eat(&mut self, ch: char) -> bool {
        self.skip_ws();
        if self.chars.get(self.pos) == Some(&ch) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn eat2(&mut self, a: char, b: char) -> bool {
        self.skip_ws();
        if self.chars.get(self.pos) == Some(&a) && self.chars.get(self.pos + 1) == Some(&b) {
            self.pos += 2;
            true
        } else {
            false
        }
    }

    /// Resolve a variable name to its integer value.
    fn var_val(&self, name: &str) -> i64 {
        resolve_var(self.proc, name)
            // Like bash, accept blanks and newlines around the number.
            .and_then(|v| {
                v.trim_matches(|c| matches!(c, ' ' | '\t' | '\n'))
                    .parse()
                    .ok()
            })
            .unwrap_or(0)
    }

    // Precedence levels (lowest to highest):
    // comma, assign, ternary, logor, logand, bitor, bitxor, bitand,
    // equality, relational, shift, additive, multiplicative, exponent, unary, primary

    fn comma(&mut self) -> i64 {
        let mut val = self.assign();
        while self.eat(',') {
            val = self.assign();
        }
        val
    }

    fn assign(&mut self) -> i64 {
        // Look ahead for var = expr, var += expr, etc.
        let save = self.pos;
        self.skip_ws();
        if self.pos < self.chars.len()
            && (self.chars[self.pos].is_ascii_alphabetic() || self.chars[self.pos] == '_')
        {
            let start = self.pos;
            while self.pos < self.chars.len()
                && (self.chars[self.pos].is_ascii_alphanumeric() || self.chars[self.pos] == '_')
            {
                self.pos += 1;
            }
            let name: String = self.chars[start..self.pos].iter().collect();
            self.skip_ws();

            // Check for assignment operators
            if let Some(op) = self.try_assign_op() {
                let rhs = self.nested(Self::assign);
                let val = match op {
                    '=' => rhs,
                    '+' => self.var_val(&name) + rhs,
                    '-' => self.var_val(&name) - rhs,
                    '*' => self.var_val(&name) * rhs,
                    '/' => {
                        if rhs != 0 {
                            self.var_val(&name) / rhs
                        } else {
                            0
                        }
                    }
                    '%' => {
                        if rhs != 0 {
                            self.var_val(&name) % rhs
                        } else {
                            0
                        }
                    }
                    '&' => self.var_val(&name) & rhs,
                    '^' => self.var_val(&name) ^ rhs,
                    '|' => self.var_val(&name) | rhs,
                    'L' => self.var_val(&name) << rhs, // <<= encoded as 'L'
                    'R' => self.var_val(&name) >> rhs, // >>= encoded as 'R'
                    _ => rhs,
                };
                // After an expansion error `rhs` is not a real value.
                if !self.proc.nounset_error {
                    self.proc.set_env(&name, val.to_string());
                }
                return val;
            }
            // Not an assignment — backtrack
            self.pos = save;
        } else {
            self.pos = save;
        }
        self.ternary()
    }

    /// Try to consume an assignment operator. Returns the op char or None.
    fn try_assign_op(&mut self) -> Option<char> {
        self.skip_ws();
        let c = self.chars.get(self.pos).copied()?;
        match c {
            '=' if self.chars.get(self.pos + 1) != Some(&'=') => {
                self.pos += 1;
                Some('=')
            }
            '+' | '-' | '*' | '/' | '%' | '&' | '^' | '|'
                if self.chars.get(self.pos + 1) == Some(&'=') =>
            {
                self.pos += 2;
                Some(c)
            }
            '<' if self.chars.get(self.pos + 1) == Some(&'<')
                && self.chars.get(self.pos + 2) == Some(&'=') =>
            {
                self.pos += 3;
                Some('L')
            }
            '>' if self.chars.get(self.pos + 1) == Some(&'>')
                && self.chars.get(self.pos + 2) == Some(&'=') =>
            {
                self.pos += 3;
                Some('R')
            }
            _ => None,
        }
    }

    fn ternary(&mut self) -> i64 {
        let cond = self.logor();
        if self.eat('?') {
            let then_val = self.nested(Self::assign);
            let _ = self.eat(':');
            let else_val = self.nested(Self::assign);
            if cond != 0 { then_val } else { else_val }
        } else {
            cond
        }
    }

    fn logor(&mut self) -> i64 {
        let mut val = self.logand();
        while self.eat2('|', '|') {
            val = if val != 0 || self.logand() != 0 { 1 } else { 0 };
        }
        val
    }

    fn logand(&mut self) -> i64 {
        let mut val = self.bitor();
        while self.eat2('&', '&') {
            val = if val != 0 && self.bitor() != 0 { 1 } else { 0 };
        }
        val
    }

    fn bitor(&mut self) -> i64 {
        let mut val = self.bitxor();
        loop {
            self.skip_ws();
            if self.chars.get(self.pos) == Some(&'|') && self.chars.get(self.pos + 1) != Some(&'|')
            {
                self.pos += 1;
                val |= self.bitxor();
            } else {
                break;
            }
        }
        val
    }

    fn bitxor(&mut self) -> i64 {
        let mut val = self.bitand();
        loop {
            self.skip_ws();
            if self.chars.get(self.pos) == Some(&'^') && self.chars.get(self.pos + 1) != Some(&'=')
            {
                self.pos += 1;
                val ^= self.bitand();
            } else {
                break;
            }
        }
        val
    }

    fn bitand(&mut self) -> i64 {
        let mut val = self.equality();
        loop {
            self.skip_ws();
            if self.chars.get(self.pos) == Some(&'&')
                && self.chars.get(self.pos + 1) != Some(&'&')
                && self.chars.get(self.pos + 1) != Some(&'=')
            {
                self.pos += 1;
                val &= self.equality();
            } else {
                break;
            }
        }
        val
    }

    fn equality(&mut self) -> i64 {
        let mut val = self.relational();
        loop {
            if self.eat2('=', '=') {
                val = (val == self.relational()) as i64;
            } else if self.eat2('!', '=') {
                val = (val != self.relational()) as i64;
            } else {
                break;
            }
        }
        val
    }

    fn relational(&mut self) -> i64 {
        let mut val = self.shift();
        loop {
            if self.eat2('<', '=') {
                val = (val <= self.shift()) as i64;
            } else if self.eat2('>', '=') {
                val = (val >= self.shift()) as i64;
            } else {
                self.skip_ws();
                let (c0, c1) = (
                    self.chars.get(self.pos).copied(),
                    self.chars.get(self.pos + 1).copied(),
                );
                if c0 == Some('<') && c1 != Some('<') && c1 != Some('=') {
                    self.pos += 1;
                    val = (val < self.shift()) as i64;
                } else if c0 == Some('>') && c1 != Some('>') && c1 != Some('=') {
                    self.pos += 1;
                    val = (val > self.shift()) as i64;
                } else {
                    break;
                }
            }
        }
        val
    }

    fn shift(&mut self) -> i64 {
        let mut val = self.additive();
        loop {
            self.skip_ws();
            if self.chars.get(self.pos) == Some(&'<')
                && self.chars.get(self.pos + 1) == Some(&'<')
                && self.chars.get(self.pos + 2) != Some(&'=')
            {
                self.pos += 2;
                val <<= self.additive();
            } else if self.chars.get(self.pos) == Some(&'>')
                && self.chars.get(self.pos + 1) == Some(&'>')
                && self.chars.get(self.pos + 2) != Some(&'=')
            {
                self.pos += 2;
                val >>= self.additive();
            } else {
                break;
            }
        }
        val
    }

    fn additive(&mut self) -> i64 {
        let mut val = self.multiplicative();
        loop {
            self.skip_ws();
            let c = self.chars.get(self.pos).copied();
            let c1 = self.chars.get(self.pos + 1).copied();
            if c == Some('+') && c1 != Some('=') && c1 != Some('+') {
                self.pos += 1;
                val += self.multiplicative();
            } else if c == Some('-') && c1 != Some('=') && c1 != Some('-') {
                self.pos += 1;
                val -= self.multiplicative();
            } else {
                break;
            }
        }
        val
    }

    fn multiplicative(&mut self) -> i64 {
        let mut val = self.exponent();
        loop {
            self.skip_ws();
            let c = self.chars.get(self.pos).copied();
            let c1 = self.chars.get(self.pos + 1).copied();
            if c == Some('*') && c1 != Some('*') && c1 != Some('=') {
                self.pos += 1;
                val *= self.exponent();
            } else if c == Some('/') && c1 != Some('=') {
                self.pos += 1;
                let r = self.exponent();
                val = if r != 0 { val / r } else { 0 };
            } else if c == Some('%') && c1 != Some('=') {
                self.pos += 1;
                let r = self.exponent();
                val = if r != 0 { val % r } else { 0 };
            } else {
                break;
            }
        }
        val
    }

    fn exponent(&mut self) -> i64 {
        let val = self.unary();
        if self.eat2('*', '*') {
            let exp = self.nested(Self::exponent); // right-associative
            if exp < 0 {
                0
            } else {
                val.wrapping_pow(exp as u32)
            }
        } else {
            val
        }
    }

    fn unary(&mut self) -> i64 {
        self.skip_ws();
        match self.peek() {
            Some('-') if self.chars.get(self.pos + 1) != Some(&'=') => {
                self.pos += 1;
                -self.nested(Self::unary)
            }
            Some('+')
                if self.chars.get(self.pos + 1) != Some(&'=')
                    && self.chars.get(self.pos + 1) != Some(&'+') =>
            {
                self.pos += 1;
                self.nested(Self::unary)
            }
            Some('!') if self.chars.get(self.pos + 1) != Some(&'=') => {
                self.pos += 1;
                if self.nested(Self::unary) == 0 { 1 } else { 0 }
            }
            Some('~') => {
                self.pos += 1;
                !self.nested(Self::unary)
            }
            _ => self.postfix(),
        }
    }

    fn postfix(&mut self) -> i64 {
        // Check for pre-increment/decrement
        if self.eat2('+', '+') {
            let name = self.read_name();
            let val = self.var_val(&name) + 1;
            self.proc.set_env(&name, val.to_string());
            return val;
        }
        if self.eat2('-', '-') {
            let name = self.read_name();
            let val = self.var_val(&name) - 1;
            self.proc.set_env(&name, val.to_string());
            return val;
        }

        // Post-increment/decrement: only if primary was a variable
        // We handle this by checking for ++ or -- after primary
        // but we need the variable name. For simplicity, check the chars.
        self.primary()
    }

    fn read_name(&mut self) -> String {
        self.skip_ws();
        let start = self.pos;
        while self.pos < self.chars.len()
            && (self.chars[self.pos].is_ascii_alphanumeric() || self.chars[self.pos] == '_')
        {
            self.pos += 1;
        }
        self.chars[start..self.pos].iter().collect()
    }

    fn primary(&mut self) -> i64 {
        self.skip_ws();
        if self.pos >= self.chars.len() {
            return 0;
        }

        let ch = self.chars[self.pos];

        // Parenthesized expression
        if ch == '(' {
            self.pos += 1;
            let val = self.nested(Self::comma);
            let _ = self.eat(')');
            return val;
        }

        // Number (decimal, octal, hex)
        if ch.is_ascii_digit() {
            return self.read_number();
        }

        // $VAR reference
        if ch == '$' {
            self.pos += 1;
            if self.pos < self.chars.len() && self.chars[self.pos] == '{' {
                self.pos += 1;
                let name = self.read_name();
                let _ = self.eat('}');
                return self.var_val(&name);
            }
            let name = self.read_name();
            return self.var_val(&name);
        }

        // Bare variable name
        if ch.is_ascii_alphabetic() || ch == '_' {
            let name = self.read_name();
            return self.var_val(&name);
        }

        0
    }

    fn read_number(&mut self) -> i64 {
        let start = self.pos;
        if self.chars[self.pos] == '0' && self.pos + 1 < self.chars.len() {
            match self.chars[self.pos + 1] {
                'x' | 'X' => {
                    self.pos += 2;
                    while self.pos < self.chars.len() && self.chars[self.pos].is_ascii_hexdigit() {
                        self.pos += 1;
                    }
                    let s: String = self.chars[start..self.pos].iter().collect();
                    return i64::from_str_radix(&s[2..], 16).unwrap_or(0);
                }
                '0'..='7' => {
                    self.pos += 1;
                    while self.pos < self.chars.len() && matches!(self.chars[self.pos], '0'..='7') {
                        self.pos += 1;
                    }
                    let s: String = self.chars[start + 1..self.pos].iter().collect();
                    return i64::from_str_radix(&s, 8).unwrap_or(0);
                }
                _ => {}
            }
        }
        while self.pos < self.chars.len() && self.chars[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        let s: String = self.chars[start..self.pos].iter().collect();
        s.parse().unwrap_or(0)
    }
}

/// Resolve a variable name to its value (None if unset).
fn resolve_var(proc: &Process, name: &str) -> Option<String> {
    match name {
        "?" => Some(proc.last_exit.to_string()),
        "$" => Some(proc.pid.to_string()),
        "!" => proc.last_bg_pid.map(|p| p.to_string()),
        "#" => Some(proc.args.len().to_string()),
        "RANDOM" => Some(proc.next_random().to_string()),
        "-" => {
            let mut flags = String::new();
            if proc.opt_errexit {
                flags.push('e');
            }
            if proc.opt_nounset {
                flags.push('u');
            }
            if proc.opt_xtrace {
                flags.push('x');
            }
            Some(flags)
        }
        "0" => Some(proc.arg0.clone()),
        "@" | "*" => Some(proc.args.join(" ")),
        n if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => {
            // Like bash, a number too large for i64 falls back to its first digit.
            let idx = n
                .parse::<i64>()
                .unwrap_or(i64::from(n.as_bytes()[0] - b'0'));
            match idx {
                0 => Some(proc.arg0.clone()),
                idx => usize::try_from(idx - 1)
                    .ok()
                    .and_then(|i| proc.args.get(i))
                    .cloned(),
            }
        }
        _ => match split_subscript(name) {
            Some((base, "@" | "*" | "0")) => proc.env.get(base).cloned(),
            Some(_) => None,
            None => proc.env.get(name).cloned(),
        },
    }
}

/// `name[subscript]` split in two, or `None` for a plain name.
fn split_subscript(name: &str) -> Option<(&str, &str)> {
    let open = name.find('[')?;
    let inner = name[open + 1..].strip_suffix(']')?;
    Some((&name[..open], inner))
}

/// Check nounset: if `set -u` is active and the variable is unset, print error and set flag.
/// Returns true if the expansion should be suppressed (nounset error occurred).
fn check_nounset(proc: &mut Process, name: &str) -> bool {
    if !proc.opt_nounset {
        return false;
    }
    // Special variables never trigger nounset
    match name {
        "?" | "$" | "!" | "#" | "-" | "0" | "@" | "*" | "RANDOM" => return false,
        n if n.len() == 1 && n.as_bytes()[0].is_ascii_digit() => return false,
        _ => {}
    }
    if resolve_var(proc, name).is_none() {
        proc.err_msg(&format!("strands-shell: {name}: parameter not set"));
        proc.nounset_error = true;
        return true;
    }
    false
}

fn expand_part<'a>(
    os: Arc<dyn Kernel>,
    proc: &'a mut Process,
    part: &'a WordPart,
    out: &'a mut String,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + 'a>> {
    Box::pin(async move {
        match part {
            WordPart::Literal(s) | WordPart::SingleQuoted(s) => out.push_str(s),
            WordPart::Var(name) => {
                if check_nounset(proc, name) {
                    return;
                }
                if let Some(val) = resolve_var(proc, name) {
                    out.push_str(&val);
                }
            }
            WordPart::VarOp(name, op, word, colon) => {
                let val = resolve_var(proc, name);
                let is_unset_or_null = match &val {
                    None => true,
                    Some(v) => *colon && v.is_empty(),
                };
                match op.as_str() {
                    "len" => {
                        let len = match split_subscript(name) {
                            Some((_, "@" | "*")) => usize::from(val.is_some()),
                            _ => val.as_deref().unwrap_or("").len(),
                        };
                        out.push_str(&len.to_string());
                    }
                    "-" => {
                        if is_unset_or_null {
                            let w = expand_word(os, proc, word).await;
                            out.push_str(&w);
                        } else {
                            out.push_str(val.as_deref().unwrap_or(""));
                        }
                    }
                    "=" => {
                        if is_unset_or_null {
                            let w = expand_word(os, proc, word).await;
                            proc.set_env(name, &w);
                            out.push_str(&w);
                        } else {
                            out.push_str(val.as_deref().unwrap_or(""));
                        }
                    }
                    "?" => {
                        if is_unset_or_null {
                            let msg = if word.is_empty() {
                                format!("{name}: parameter not set")
                            } else {
                                expand_word(os, proc, word).await
                            };
                            proc.err_msg(&format!("strands-shell: {msg}"));
                            proc.nounset_error = true;
                        } else {
                            out.push_str(val.as_deref().unwrap_or(""));
                        }
                    }
                    "+" => {
                        if !is_unset_or_null {
                            let w = expand_word(os, proc, word).await;
                            out.push_str(&w);
                        }
                    }
                    "%" | "%%" | "#" | "##" => {
                        let s = val.as_deref().unwrap_or("");
                        let pat = expand_word(os, proc, word).await;
                        out.push_str(&trim_pattern(s, &pat, op));
                    }
                    "/" | "//" | "/#" | "/%" | "^" | "^^" | "," | ",," | ":"
                        if matches!(name.as_str(), "@" | "*") =>
                    {
                        proc.err_msg(&format!(
                            "strands-shell: ${{{name}{op}...}}: not supported for $@ and $*"
                        ));
                        proc.nounset_error = true;
                    }
                    "/" | "//" | "/#" | "/%" | "^" | "^^" | "," | ",," | ":"
                        if check_nounset(proc, name) => {}
                    "/" | "//" | "/#" | "/%" => {
                        let s = val.as_deref().unwrap_or("");
                        let pat = expand_word(os.clone(), proc, &word[..1].to_vec()).await;
                        let with = expand_word(os, proc, &word[1..].to_vec()).await;
                        out.push_str(&replace_pattern(s, &pat, &with, op));
                    }
                    "^" | "^^" | "," | ",," => {
                        let pat = expand_word(os, proc, word).await;
                        let all = op.len() == 2;
                        let mut buf = [0; 4];
                        for (i, c) in val.as_deref().unwrap_or("").chars().enumerate() {
                            if (all || i == 0)
                                && (pat.is_empty()
                                    || glob_match(
                                        pat.as_bytes(),
                                        c.encode_utf8(&mut buf).as_bytes(),
                                    ))
                            {
                                // bash maps one char to one char (towupper/towlower).
                                // The only multi-char lowercase is İ -> i + U+0307, so take
                                // the first; a multi-char uppercase (ß, ligatures) has no
                                // single-char form, so keep c.
                                if op.starts_with('^') {
                                    let mut m = c.to_uppercase();
                                    out.push(if m.len() == 1 { m.next().unwrap() } else { c });
                                } else {
                                    out.extend(c.to_lowercase().next());
                                }
                            } else {
                                out.push(c);
                            }
                        }
                    }
                    ":" if !word.is_empty() => {
                        let spec = expand_word(os, proc, word).await;
                        let s = val.as_deref().unwrap_or("");
                        match substring(proc, s, &spec) {
                            Some(_) if proc.nounset_error => {}
                            Some(sub) => out.push_str(&sub),
                            None => {
                                let length = spec.split_once(':').map_or(spec.as_str(), |(_, l)| l);
                                proc.err_msg(&format!(
                                    "strands-shell: {length}: substring expression < 0"
                                ));
                                proc.nounset_error = true;
                            }
                        }
                    }
                    _ => {
                        let op = if op == "bad" { "" } else { op };
                        let rest = expand_word(os, proc, word).await;
                        proc.err_msg(&format!(
                            "strands-shell: ${{{name}{op}{rest}}}: bad substitution"
                        ));
                        proc.nounset_error = true;
                    }
                }
            }
            WordPart::Backtick(cmd) | WordPart::DollarParen(cmd) => {
                let output = capture_output(os, proc, cmd).await;
                out.push_str(output.trim_end_matches('\n'));
            }
            WordPart::Arith(expr) => {
                let expanded = expand_arith_expr(os, proc, expr, 0).await;
                let val = eval_arith(proc, &expanded);
                // After an expansion error `val` is not a real value.
                if !proc.nounset_error {
                    out.push_str(&val.to_string());
                }
            }
            WordPart::Tilde(user) => {
                if user.is_empty() {
                    if let Some(home) = proc.env.get("HOME") {
                        out.push_str(home);
                    } else {
                        out.push('~');
                    }
                } else if user == "+" {
                    if let Some(pwd) = proc.env.get("PWD") {
                        out.push_str(pwd);
                    } else {
                        out.push('~');
                        out.push_str(user);
                    }
                } else if user == "-" {
                    if let Some(oldpwd) = proc.env.get("OLDPWD") {
                        out.push_str(oldpwd);
                    } else {
                        out.push('~');
                        out.push_str(user);
                    }
                } else {
                    // ~user: disabled for security — do not resolve
                    // system user home directories.
                    out.push('~');
                    out.push_str(user);
                }
            }
            WordPart::DoubleQuoted(parts) => {
                for p in parts {
                    expand_part(os.clone(), proc, p, out).await;
                }
            }
        }
    })
}

/// Pattern trimming for ${var%pat}, ${var%%pat}, ${var#pat}, ${var##pat}.
fn trim_pattern(s: &str, pat: &str, op: &str) -> String {
    let pat_bytes = pat.as_bytes();
    let s_bytes = s.as_bytes();
    match op {
        "%" => {
            // Remove shortest suffix matching pat. `glob_match` works on bytes,
            // so a match offset can land mid-codepoint; only slice on a char
            // boundary to avoid panicking on multibyte input (e.g. `${VAR%?}`).
            for i in (0..=s_bytes.len()).rev() {
                if s.is_char_boundary(i) && glob_match(pat_bytes, &s_bytes[i..]) {
                    return s[..i].to_string();
                }
            }
            s.to_string()
        }
        "%%" => {
            // Remove longest suffix matching pat
            for i in 0..=s_bytes.len() {
                if s.is_char_boundary(i) && glob_match(pat_bytes, &s_bytes[i..]) {
                    return s[..i].to_string();
                }
            }
            s.to_string()
        }
        "#" => {
            // Remove shortest prefix matching pat
            for i in 0..=s_bytes.len() {
                if s.is_char_boundary(i) && glob_match(pat_bytes, &s_bytes[..i]) {
                    return s[i..].to_string();
                }
            }
            s.to_string()
        }
        "##" => {
            // Remove longest prefix matching pat
            for i in (0..=s_bytes.len()).rev() {
                if s.is_char_boundary(i) && glob_match(pat_bytes, &s_bytes[..i]) {
                    return s[i..].to_string();
                }
            }
            s.to_string()
        }
        _ => s.to_string(),
    }
}

/// `${var/pat/with}` and its `//` (every match), `/#` (prefix) and `/%` (suffix) forms.
fn replace_pattern(s: &str, pat: &str, with: &str, op: &str) -> String {
    let (pat, b) = (pat.as_bytes(), s.as_bytes());
    let matches = |from: usize, to: usize| {
        s.is_char_boundary(from) && s.is_char_boundary(to) && glob_match(pat, &b[from..to])
    };
    match op {
        "/#" => match (0..=b.len()).rev().find(|&i| matches(0, i)) {
            Some(i) => format!("{with}{}", &s[i..]),
            None => s.to_string(),
        },
        "/%" => match (0..=b.len()).find(|&i| matches(i, b.len())) {
            Some(i) => format!("{}{with}", &s[..i]),
            None => s.to_string(),
        },
        _ if pat.is_empty() => s.to_string(),
        _ => {
            let mut out = String::new();
            let mut i = 0;
            let star = pat.contains(&b'*');
            let starts_match = [pat, b"*"].concat();
            while i < b.len() {
                // The longest non-empty match starting at `i`. Without a `*`, each pattern
                // byte matches at most one char, so a match is at most 4 bytes per pattern byte.
                let found = if star {
                    glob_match(&starts_match, &b[i..])
                        .then(|| (i + 1..=b.len()).rev().find(|&j| matches(i, j)))
                        .flatten()
                } else {
                    let max = (i + 4 * pat.len()).min(b.len());
                    (i + 1..=max).rev().find(|&j| matches(i, j))
                };
                if let Some(j) = found {
                    out.push_str(with);
                    i = j;
                    if op == "/" {
                        break;
                    }
                } else {
                    let c = s[i..].chars().next().unwrap();
                    out.push(c);
                    i += c.len_utf8();
                }
            }
            out.push_str(&s[i..]);
            out
        }
    }
}

/// `${var:offset}` and `${var:offset:length}`; a negative value counts from the end.
/// `None` when a negative length ends before the offset.
fn substring(proc: &mut Process, s: &str, spec: &str) -> Option<String> {
    let chars: Vec<char> = s.chars().collect();
    let n = chars.len() as i64;
    let (offset, length) = match spec.split_once(':') {
        Some((o, l)) => (o, Some(l)),
        None => (spec, None),
    };
    let mut start = eval_arith(proc, offset);
    if start < 0 {
        start = start.saturating_add(n);
    }
    if !(0..=n).contains(&start) {
        return Some(String::new());
    }
    let end = match length.map(|l| eval_arith(proc, l)) {
        None => n,
        Some(l) if l < 0 => n.saturating_add(l),
        Some(l) => start.saturating_add(l).min(n),
    };
    if end < start {
        return None;
    }
    Some(chars[start as usize..end as usize].iter().collect())
}

/// Expand a here-doc body (like double-quoted context: expand $VAR, $(cmd), `cmd`).
/// A body nested too deeply is an error; any other `$` that starts no expansion stays literal.
async fn expand_heredoc_body(
    os: Arc<dyn Kernel>,
    proc: &mut Process,
    body: &str,
) -> Result<String, String> {
    // Parse the body as if it were inside double quotes
    let mut parts: Vec<WordPart> = Vec::new();
    let mut lit = String::new();
    let mut chars = body.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '$' => match parser::collect_dollar_pub(&mut chars) {
                Ok(Some(part)) => {
                    if !lit.is_empty() {
                        parts.push(WordPart::Literal(std::mem::take(&mut lit)));
                    }
                    parts.push(part);
                }
                Err(e) if e == "nesting too deep" => return Err(e),
                _ => lit.push('$'),
            },
            '`' => {
                if !lit.is_empty() {
                    parts.push(WordPart::Literal(std::mem::take(&mut lit)));
                }
                let mut cmd = String::new();
                for c in chars.by_ref() {
                    if c == '`' {
                        break;
                    }
                    cmd.push(c);
                }
                parts.push(WordPart::Backtick(cmd));
            }
            '\\' => {
                if let Some(&next) = chars.peek() {
                    if "$`\\".contains(next) {
                        lit.push(next);
                        chars.next();
                    } else {
                        lit.push('\\');
                    }
                } else {
                    lit.push('\\');
                }
            }
            _ => lit.push(ch),
        }
    }
    if !lit.is_empty() {
        parts.push(WordPart::Literal(lit));
    }
    Ok(expand_word(os, proc, &parts).await)
}

/// Apply expanded redirections to a process. Returns Ok(()) or an error message.
async fn apply_redirects(
    os: &Arc<dyn Kernel>,
    proc: &mut Process,
    redirects: &[(Redirect, String)],
) -> Result<(), String> {
    for (redir, target) in redirects {
        match redir {
            Redirect::Write(fd, _) => {
                let opened = os
                    .open(proc, target, OpenFlags::write())
                    .await
                    .map_err(|e| format!("{target}: {e}"))?;
                let _ = proc.dup2(opened, *fd);
            }
            Redirect::Append(fd, _) => {
                let opened = os
                    .open(proc, target, OpenFlags::append())
                    .await
                    .map_err(|e| format!("{target}: {e}"))?;
                let _ = proc.dup2(opened, *fd);
            }
            Redirect::Read(fd, _) => {
                let opened = os
                    .open(proc, target, OpenFlags::read())
                    .await
                    .map_err(|e| format!("{target}: {e}"))?;
                let _ = proc.dup2(opened, *fd);
            }
            Redirect::ReadWrite(fd, _) => {
                let opened = os
                    .open(
                        proc,
                        target,
                        OpenFlags {
                            read: true,
                            write: true,
                            create: true,
                            append: false,
                            truncate: false,
                        },
                    )
                    .await
                    .map_err(|e| format!("{target}: {e}"))?;
                let _ = proc.dup2(opened, *fd);
            }
            Redirect::Clobber(fd, _) => {
                let opened = os
                    .open(proc, target, OpenFlags::write())
                    .await
                    .map_err(|e| format!("{target}: {e}"))?;
                let _ = proc.dup2(opened, *fd);
            }
            Redirect::DupWrite(STDOUT, word)
                if names_file(target) && splits(proc, word, target) =>
            {
                return Err(format!("{target}: ambiguous redirect"));
            }
            // `>&word` with a word that isn't an fd number or `-` is `>word 2>&1`.
            Redirect::DupWrite(STDOUT, _) if names_file(target) => {
                let opened = os
                    .open(proc, target, OpenFlags::write())
                    .await
                    .map_err(|e| format!("{target}: {e}"))?;
                let _ = proc.dup2(opened, STDOUT);
                proc.dup_fd(STDOUT, STDERR)
                    .await
                    .map_err(|e| format!("{target}: {e}"))?;
            }
            Redirect::DupWrite(fd, _) | Redirect::DupRead(fd, _) => {
                if target == "-" {
                    proc.close(*fd);
                } else {
                    let src_fd: u32 = target
                        .parse()
                        .map_err(|_| format!("{target}: bad file descriptor"))?;
                    proc.dup_fd(src_fd, *fd)
                        .await
                        .map_err(|e| format!("{target}: {e}"))?;
                }
            }
            Redirect::HereDoc(fd, _, body, _, quoted) => {
                let content = if *quoted {
                    body.clone()
                } else {
                    let content = expand_heredoc_body(os.clone(), proc, body).await?;
                    if proc.nounset_error {
                        return Err("here-document: expansion failed".to_string());
                    }
                    if let Some(msg) = proc.check_limits() {
                        return Err(msg.trim_start_matches("strands-shell: ").to_string());
                    }
                    content
                };
                let (tx, rx) = os::pipe(64);
                let data = bytes::Bytes::from(content);
                tokio::spawn(async move {
                    let _ = tx.send(data).await;
                });
                proc.set_channel_reader(*fd, rx);
            }
        }
    }
    Ok(())
}

/// Expand a Vec<Word> (args) into Vec<String>, with IFS field splitting.
async fn expand_words(os: Arc<dyn Kernel>, proc: &mut Process, words: &[Word]) -> Vec<String> {
    let mut result = Vec::with_capacity(words.len());
    for w in words {
        result.extend(expand_word_split(os.clone(), proc, w).await);
    }
    result
}

/// Run a command string in a subshell and capture its stdout.
async fn capture_output(os: Arc<dyn Kernel>, proc: &mut Process, cmd: &str) -> String {
    if proc.max_input > 0 && cmd.len() > proc.max_input {
        proc.err_msg("strands-shell: input too large");
        proc.last_exit = 1;
        proc.last_subst_status = Some(1);
        return String::new();
    }
    let command_line = match parser::parse(cmd) {
        Ok(cl) => cl,
        Err(_) => {
            proc.last_subst_status = Some(1);
            return String::new();
        }
    };
    let mut sub = proc.fork();
    sub.depth += 1;
    if let Some(msg) = sub.check_limits() {
        proc.err_msg(msg);
        proc.last_exit = 1;
        proc.last_subst_status = Some(1);
        return String::new();
    }
    proc.transfer_fd(STDIN, &mut sub);
    let (output, result) = run_capturing_status(os, &mut sub, &command_line).await;
    sub.transfer_fd(STDIN, proc);
    if !sub.captured_stderr.is_empty() {
        proc.write_stderr(&sub.captured_stderr);
    }
    proc.last_subst_status = Some(captured_status(result, sub.last_exit));
    proc.deadline_stop |= sub.deadline_stop;
    output
}

/// Whether `pipeline` is a lone `break`, `continue`, `exit` or `return`, with or without `builtin`.
fn is_control_flow(pipeline: &[parser::Command]) -> bool {
    let [command] = pipeline else {
        return false;
    };
    let mut names = command.args.iter().map(parser::word_to_str);
    let mut name = names.next().flatten();
    if name.as_deref() == Some("builtin") {
        name = names.next().flatten();
    }
    matches!(
        name.as_deref(),
        Some("break" | "continue" | "exit" | "return")
    )
}

/// Prepare control flow without propagating it until its redirections succeed.
async fn execute_captured_control_flow(
    os: Arc<dyn Kernel>,
    proc: &mut Process,
    pipeline: &[parser::Command],
) -> Result<i32, ControlFlow> {
    // Expand the command arguments before the redirection targets, as run_pipeline does.
    let result = Box::pin(execute_pipeline_checked(os.clone(), proc, pipeline)).await;
    let mut redirects = Vec::new();
    for redir in &pipeline[0].redirects {
        let target = match redir {
            Redirect::Write(_, word)
            | Redirect::Append(_, word)
            | Redirect::Read(_, word)
            | Redirect::ReadWrite(_, word)
            | Redirect::Clobber(_, word)
            | Redirect::DupWrite(_, word)
            | Redirect::DupRead(_, word) => expand_word(os.clone(), proc, word).await,
            Redirect::HereDoc(..) => String::new(),
        };
        redirects.push((redir.clone(), target));
    }
    if proc.nounset_error {
        return Ok(2);
    }
    if let Some(msg) = proc.check_limits() {
        proc.err_msg(msg);
        return Err(ControlFlow::Exit(1));
    }
    if redirects.is_empty() {
        return result;
    }

    // These commands produce no output, but need stdout/stderr for fd duplication.
    // Keep their redirections local so a failed command cannot alter the caller's fds.
    let mut io_proc = proc.fork();
    let (out_tx, _out_rx) = os::pipe(64);
    let (err_tx, _err_rx) = os::pipe(64);
    io_proc.set_channel_writer(STDOUT, out_tx);
    io_proc.set_channel_writer(STDERR, err_tx);
    let redirected = apply_redirects(&os, &mut io_proc, &redirects).await;
    proc.captured_stderr.push_str(&io_proc.captured_stderr);
    drop(io_proc);
    // Closing redirected writers lets the VFS finish any pending writes.
    tokio::task::yield_now().await;
    if let Err(msg) = redirected {
        proc.err_msg(&format!("strands-shell: {msg}"));
        return Ok(1);
    }
    result
}

/// Run one pipeline with its stdout captured, through the dispatch a direct run takes.
async fn capture_pipeline_checked(
    os: Arc<dyn Kernel>,
    proc: &mut Process,
    pipeline: &[parser::Command],
) -> (Result<i32, ControlFlow>, String) {
    let saved_capture = std::mem::replace(&mut proc.capture, true);
    let saved_output = std::mem::take(&mut proc.captured_output);
    let mut saved_stdout = Process::empty();
    proc.transfer_fd(STDOUT, &mut saved_stdout);
    let result = Box::pin(execute_pipeline_checked(os, proc, pipeline)).await;
    proc.capture = saved_capture;
    proc.close(STDOUT);
    saved_stdout.transfer_fd(STDOUT, proc);
    let output = std::mem::replace(&mut proc.captured_output, saved_output);
    (result, output)
}

/// The exit status of a captured command line that ran to its end or stopped on control flow.
fn captured_status(result: Result<i32, ControlFlow>, last_exit: i32) -> i32 {
    match result {
        Ok(code) | Err(ControlFlow::Exit(code) | ControlFlow::Return(code)) => code,
        Err(_) => last_exit,
    }
}

/// Execute a command line, capturing stdout along with the exit status of the last
/// item it ran or the control flow that stopped it.
async fn run_capturing_status(
    os: Arc<dyn Kernel>,
    proc: &mut Process,
    command_line: &parser::CommandLine,
) -> (String, Result<i32, ControlFlow>) {
    let mut output = String::new();
    let mut last_exit = 0;
    let mut skip = false;
    let mut flow = None;
    for (i, (item, connector)) in command_line.iter().enumerate() {
        if i > 0 {
            match &command_line[i - 1].1 {
                Some(Connector::And) => skip = last_exit != 0,
                Some(Connector::Or) => skip = last_exit == 0,
                _ => skip = false,
            }
        }
        if !skip {
            if let Some(msg) = proc.check_limits() {
                proc.err_msg(msg);
                return (output, Err(ControlFlow::Exit(1)));
            }
            // A left side of && or || ignores errexit throughout its body.
            let ignored = u32::from(matches!(
                connector,
                Some(Connector::And) | Some(Connector::Or)
            ));
            proc.errexit_ignored += ignored;
            let (exit, out) = match item {
                Item::Pipeline(pipeline, negated) if is_control_flow(pipeline) => {
                    match execute_captured_control_flow(os.clone(), proc, pipeline).await {
                        Ok(exit) => {
                            let exit = if *negated { i32::from(exit == 0) } else { exit };
                            (exit, String::new())
                        }
                        Err(control) => {
                            flow = Some(control);
                            (proc.last_exit, String::new())
                        }
                    }
                }
                Item::Pipeline(pipeline, negated) => {
                    match capture_pipeline_checked(os.clone(), proc, pipeline).await {
                        (Ok(exit), out) => {
                            let exit = if *negated { i32::from(exit == 0) } else { exit };
                            (exit, out)
                        }
                        // Captured background jobs run in the foreground, but their
                        // exit must not end the command substitution.
                        (Err(ControlFlow::Exit(exit)), out)
                            if matches!(connector, Some(Connector::Background)) =>
                        {
                            proc.refused_array = false;
                            let exit = if *negated { i32::from(exit == 0) } else { exit };
                            (exit, out)
                        }
                        (Err(control), out) => {
                            flow = Some(control);
                            (proc.last_exit, out)
                        }
                    }
                }
                Item::Group(cl) => {
                    let (s, result) = Box::pin(run_capturing_status(os.clone(), proc, cl)).await;
                    match result {
                        Ok(exit) => (exit, s),
                        Err(control) => {
                            flow = Some(control);
                            (proc.last_exit, s)
                        }
                    }
                }
                Item::Subshell(cl) => {
                    let mut sub = proc.fork();
                    sub.depth += 1;
                    let ran = if let Some(msg) = sub.check_limits() {
                        sub.err_msg(msg);
                        (1, String::new())
                    } else {
                        proc.transfer_fd(STDIN, &mut sub);
                        let (s, result) =
                            Box::pin(run_capturing_status(os.clone(), &mut sub, cl)).await;
                        sub.transfer_fd(STDIN, proc);
                        (captured_status(result, sub.last_exit), s)
                    };
                    proc.captured_stderr.push_str(&sub.captured_stderr);
                    ran
                }
                Item::If {
                    branches,
                    else_body,
                } => {
                    let mut result = (String::new(), Ok(0));
                    let mut matched = false;
                    for (cond, body) in branches {
                        let saved = proc.opt_errexit;
                        proc.opt_errexit = false;
                        let cond =
                            Box::pin(execute_command_line_inner(os.clone(), proc, cond)).await;
                        proc.opt_errexit = saved;
                        match cond {
                            Ok(0) => {
                                result =
                                    Box::pin(run_capturing_status(os.clone(), proc, body)).await;
                            }
                            Ok(_) => continue,
                            Err(control) => result = (String::new(), Err(control)),
                        }
                        matched = true;
                        break;
                    }
                    if !matched && let Some(body) = else_body {
                        result = Box::pin(run_capturing_status(os.clone(), proc, body)).await;
                    }
                    let (s, result) = result;
                    match result {
                        Ok(exit) => (exit, s),
                        Err(control) => {
                            flow = Some(control);
                            (proc.last_exit, s)
                        }
                    }
                }
                Item::While { condition, body } | Item::Until { condition, body } => {
                    let is_until = matches!(item, Item::Until { .. });
                    let mut s = String::new();
                    let mut exit = 0;
                    loop {
                        let saved = proc.opt_errexit;
                        proc.opt_errexit = false;
                        let cond =
                            Box::pin(execute_command_line_inner(os.clone(), proc, condition)).await;
                        proc.opt_errexit = saved;
                        let result = match cond {
                            Ok(cond_exit) => {
                                if (is_until && cond_exit == 0) || (!is_until && cond_exit != 0) {
                                    break;
                                }
                                let (out, result) =
                                    Box::pin(run_capturing_status(os.clone(), proc, body)).await;
                                s.push_str(&out);
                                result
                            }
                            // `continue` in a condition ends its loop.
                            Err(ControlFlow::Continue(n)) if n <= 1 => break,
                            Err(control) => Err(control),
                        };
                        match result.map_err(loop_control) {
                            Ok(body_exit) => exit = body_exit,
                            Err(Ok(true)) => continue,
                            Err(Ok(false)) => break,
                            Err(Err(control)) => {
                                flow = Some(control);
                                break;
                            }
                        }
                    }
                    (exit, s)
                }
                Item::For { var, words, body } => {
                    let expanded = expand_words(os.clone(), proc, words).await;
                    let mut s = String::new();
                    let mut exit = 0;
                    for val in &expanded {
                        proc.set_env(var, val);
                        let (out, result) =
                            Box::pin(run_capturing_status(os.clone(), proc, body)).await;
                        s.push_str(&out);
                        match result.map_err(loop_control) {
                            Ok(body_exit) => exit = body_exit,
                            Err(Ok(true)) => continue,
                            Err(Ok(false)) => break,
                            Err(Err(control)) => {
                                flow = Some(control);
                                break;
                            }
                        }
                    }
                    (exit, s)
                }
                Item::Conditional(terms) => (
                    Box::pin(execute_conditional(os.clone(), proc, terms)).await,
                    String::new(),
                ),
                Item::Case { word, arms } => {
                    let value = expand_word(os.clone(), proc, word).await;
                    let mut s = String::new();
                    let mut exit = 0;
                    for arm in arms {
                        let mut matched = false;
                        for pat in &arm.patterns {
                            let p = expand_pattern(os.clone(), proc, pat).await;
                            if case_match(&p, &value) {
                                matched = true;
                                break;
                            }
                        }
                        if matched {
                            let result;
                            (s, result) =
                                Box::pin(run_capturing_status(os.clone(), proc, &arm.body)).await;
                            match result {
                                Ok(body_exit) => exit = body_exit,
                                Err(control) => {
                                    flow = Some(control);
                                    exit = proc.last_exit;
                                }
                            }
                            break;
                        }
                    }
                    (exit, s)
                }
                Item::CompoundPipeline {
                    compound,
                    tail,
                    negated,
                } if tail.is_empty() => {
                    let compound_cl = vec![(*compound.clone(), None)];
                    let ignored = u32::from(*negated);
                    proc.errexit_ignored += ignored;
                    let (s, result) =
                        Box::pin(run_capturing_status(os.clone(), proc, &compound_cl)).await;
                    proc.errexit_ignored -= ignored;
                    match result {
                        Ok(exit) if *negated => (i32::from(exit == 0), s),
                        Ok(exit) => (exit, s),
                        Err(control) => {
                            flow = Some(control);
                            (proc.last_exit, s)
                        }
                    }
                }
                Item::CompoundPipeline {
                    compound,
                    tail,
                    negated,
                } => {
                    let compound_cl = vec![(*compound.clone(), None)];
                    let (captured, result) =
                        Box::pin(run_capturing_status(os.clone(), proc, &compound_cl)).await;
                    let compound_exit = captured_status(result, proc.last_exit);
                    // The stage's refusal must not mask an exit in a later function.
                    proc.refused_array = false;
                    let (tx, rx) = os::pipe(64);
                    let mut tasks = ForegroundTasks::new(os.as_ref(), proc);
                    let handle = tokio::task::spawn_local(async move {
                        if !captured.is_empty() {
                            let _ = tx.send(Bytes::from(captured.into_bytes())).await;
                        }
                    });
                    tasks.own(&handle);
                    let saved_stdin = take_stdin(proc);
                    proc.set_channel_reader(STDIN, rx);
                    // Capture the tail like `capture_pipeline_checked`, so a function call
                    // there can't write past the enclosing `$( )`, redirect or pipe.
                    let saved_capture = std::mem::replace(&mut proc.capture, true);
                    let saved_output = std::mem::take(&mut proc.captured_output);
                    let mut saved_stdout = Process::empty();
                    proc.transfer_fd(STDOUT, &mut saved_stdout);
                    let (mut exit, mut out) =
                        Box::pin(execute_pipeline_capture(os.clone(), proc, tail)).await;
                    proc.capture = saved_capture;
                    proc.close(STDOUT);
                    saved_stdout.transfer_fd(STDOUT, proc);
                    out.push_str(&std::mem::replace(&mut proc.captured_output, saved_output));
                    // The tail is a pipeline stage, so `exit` in it ends only that stage.
                    proc.pending_exit = false;
                    let _ = handle.await;
                    proc.close(STDIN);
                    give_stdin(proc, saved_stdin);
                    if let Err(flow) = stop_at_deadline(proc) {
                        proc.errexit_ignored -= ignored;
                        output.push_str(&out);
                        return (output, Err(flow));
                    }
                    if proc.opt_pipefail && exit == 0 {
                        exit = compound_exit;
                    }
                    if *negated {
                        exit = if exit == 0 { 1 } else { 0 };
                    }
                    (exit, out)
                }
                Item::Function { name, body } => {
                    proc.set_function(name, body.clone());
                    (0, String::new())
                }
                Item::CompoundRedirect { item, redirects } => {
                    let mut expanded = Vec::new();
                    for redir in redirects {
                        let target = match redir {
                            Redirect::Write(_, w)
                            | Redirect::Append(_, w)
                            | Redirect::Read(_, w)
                            | Redirect::ReadWrite(_, w)
                            | Redirect::Clobber(_, w)
                            | Redirect::DupWrite(_, w)
                            | Redirect::DupRead(_, w) => expand_word(os.clone(), proc, w).await,
                            Redirect::HereDoc(..) => String::new(),
                        };
                        expanded.push((redir.clone(), target));
                    }
                    if let Some(msg) = proc.check_limits() {
                        proc.errexit_ignored -= ignored;
                        proc.err_msg(msg);
                        return (output, Err(ControlFlow::Exit(1)));
                    }
                    // Separate stdin vs stdout redirects
                    let mut stdin_redir = Vec::new();
                    let mut stdout_redir = Vec::new();
                    for (redir, target) in &expanded {
                        match redir {
                            Redirect::Read(..)
                            | Redirect::ReadWrite(..)
                            | Redirect::DupRead(..)
                            | Redirect::HereDoc(..) => {
                                stdin_redir.push((redir.clone(), target.clone()))
                            }
                            _ => stdout_redir.push((redir.clone(), target.clone())),
                        }
                    }
                    let mut sub = proc.fork();
                    if !stdin_redir.is_empty() {
                        if let Err(msg) = apply_redirects(&os, &mut sub, &stdin_redir).await {
                            Box::pin(write_caller(
                                proc,
                                STDERR,
                                format!("strands-shell: {msg}\n"),
                            ))
                            .await;
                            // A failed expansion in the here-document stops this script too.
                            if sub.nounset_error {
                                flow = Some(ControlFlow::Exit(2));
                            }
                            (1, String::new())
                        } else {
                            let inner_cl = vec![(*item.clone(), None)];
                            let (s, result) =
                                Box::pin(run_capturing_status(os.clone(), &mut sub, &inner_cl))
                                    .await;
                            if let Err(control) = result {
                                flow = Some(control);
                            }
                            (0, s)
                        }
                    } else if !stdout_redir.is_empty() {
                        // Use execute_item which handles CompoundRedirect properly
                        let cr = Item::CompoundRedirect {
                            item: item.clone(),
                            redirects: redirects.clone(),
                        };
                        let saved_capture = std::mem::replace(&mut proc.capture, true);
                        let saved_output = std::mem::take(&mut proc.captured_output);
                        let result = Box::pin(execute_item(os.clone(), proc, &cr)).await;
                        proc.capture = saved_capture;
                        let out = std::mem::replace(&mut proc.captured_output, saved_output);
                        match result {
                            Ok(exit) => (exit, out),
                            Err(control) => {
                                flow = Some(control);
                                (proc.last_exit, out)
                            }
                        }
                    } else {
                        let inner_cl = vec![(*item.clone(), None)];
                        let (s, result) =
                            Box::pin(run_capturing_status(os.clone(), &mut sub, &inner_cl)).await;
                        if let Err(control) = result {
                            flow = Some(control);
                        }
                        (0, s)
                    }
                }
            };
            proc.errexit_ignored -= ignored;
            last_exit = exit;
            proc.last_exit = exit;
            output.push_str(&out);
            if proc.max_output > 0 && output.len() > proc.max_output {
                proc.err_msg("strands-shell: output size limit exceeded");
                output.truncate(os::floor_char_boundary(&output, proc.max_output));
                proc.last_exit = 1;
                break;
            }
            if let Some(control) = flow {
                return (output, Err(control));
            }
        }
    }
    (output, Ok(last_exit))
}

/// Inner execute that propagates ControlFlow.
async fn execute_command_line_inner(
    os: Arc<dyn Kernel>,
    proc: &mut Process,
    command_line: &parser::CommandLine,
) -> Result<i32, ControlFlow> {
    let mut last_exit = 0i32;
    let mut skip = false;
    for (i, (item, connector)) in command_line.iter().enumerate() {
        if i > 0 {
            match &command_line[i - 1].1 {
                Some(Connector::And) => skip = last_exit != 0,
                Some(Connector::Or) => skip = last_exit == 0,
                Some(Connector::Background) => skip = false,
                _ => skip = false,
            }
        }
        if !skip {
            // Background: spawn in a forked process, don't wait
            if matches!(connector, Some(Connector::Background)) {
                if proc.max_bg_jobs > 0 && proc.bg_jobs.len() >= proc.max_bg_jobs {
                    proc.err_msg("strands-shell: too many background jobs");
                    last_exit = 1;
                    proc.last_exit = 1;
                    continue;
                }
                let os2 = os.clone();
                let mut sub = proc.fork();
                sub.isolate_host_writes();
                sub.in_background_job = true;
                let item = item.clone();
                proc.bg_counter += 1;
                let pid = proc.bg_counter;
                proc.last_bg_pid = Some(pid);
                let handle = tokio::task::spawn_local(async move {
                    let code = match execute_item(os2, &mut sub, &item).await {
                        Ok(n) => n,
                        Err(ControlFlow::Exit(n)) => n,
                        Err(_) => sub.last_exit,
                    };
                    let stdout = std::mem::take(&mut sub.captured_output);
                    let stderr = std::mem::take(&mut sub.captured_stderr);
                    (code, stdout, stderr)
                });
                proc.add_background_job(handle);
                last_exit = 0;
                proc.last_exit = 0;
                continue;
            }

            // Determine if this item is in a "tested" context (suppresses errexit).
            // Tested = followed by && or ||, or inverted by `!`.
            let and_or = matches!(connector, Some(Connector::And) | Some(Connector::Or));
            let tested = and_or
                || matches!(
                    item,
                    Item::Pipeline(_, true) | Item::CompoundPipeline { negated: true, .. }
                );

            // Like `!`, a left side of && or || ignores errexit throughout its
            // body, including function, group and eval bodies it runs.
            let ignored = u32::from(and_or);
            proc.errexit_ignored += ignored;
            let result = execute_item(os.clone(), proc, item).await;
            proc.errexit_ignored -= ignored;
            last_exit = result?;
            proc.last_exit = last_exit;
            if last_exit == 0
                && let Some(msg) = proc.check_limits()
            {
                proc.err_msg(msg);
                return Err(ControlFlow::Exit(1));
            }

            // errexit: if set -e is active and command failed and not in tested context
            if proc.opt_errexit && proc.errexit_ignored == 0 && last_exit != 0 && !tested {
                return Err(ControlFlow::Exit(last_exit));
            }
        }
    }
    Ok(last_exit)
}

async fn execute_item(
    os: Arc<dyn Kernel>,
    proc: &mut Process,
    item: &parser::Item,
) -> Result<i32, ControlFlow> {
    if let Some(msg) = proc.check_limits() {
        proc.err_msg(msg);
        return Err(ControlFlow::Exit(1));
    }
    match item {
        Item::Pipeline(pipeline, negated) => {
            let ignored = u32::from(*negated);
            proc.errexit_ignored += ignored;
            let result = execute_pipeline_checked(os, proc, pipeline).await;
            proc.errexit_ignored -= ignored;
            let mut exit = result?;
            if *negated {
                exit = if exit == 0 { 1 } else { 0 };
            }
            Ok(exit)
        }
        Item::CompoundPipeline {
            compound,
            tail,
            negated,
        } if tail.is_empty() => {
            let ignored = u32::from(*negated);
            proc.errexit_ignored += ignored;
            let result = Box::pin(execute_item(os, proc, compound)).await;
            proc.errexit_ignored -= ignored;
            let exit = result?;
            Ok(if *negated { i32::from(exit == 0) } else { exit })
        }
        Item::Group(cl) => Box::pin(execute_command_line_inner(os, proc, cl)).await,
        Item::Subshell(cl) => {
            let mut sub = proc.fork();
            sub.depth += 1;
            if let Some(msg) = sub.check_limits() {
                sub.err_msg(msg);
                return Ok(1);
            }
            proc.transfer_fd(STDIN, &mut sub);
            let r = Box::pin(execute_command_line_inner(os, &mut sub, cl)).await;
            sub.transfer_fd(STDIN, proc);
            if proc.capture {
                proc.captured_output.push_str(&sub.captured_output);
                proc.captured_stderr.push_str(&sub.captured_stderr);
            }
            match r {
                Ok(n) => Ok(n),
                Err(ControlFlow::Exit(n)) => Ok(n),
                Err(e) => Err(e),
            }
        }
        Item::If {
            branches,
            else_body,
        } => Box::pin(execute_if(os, proc, branches, else_body.as_ref())).await,
        Item::While { condition, body } => {
            Box::pin(execute_while(os, proc, condition, body, false)).await
        }
        Item::Until { condition, body } => {
            Box::pin(execute_while(os, proc, condition, body, true)).await
        }
        Item::For { var, words, body } => Box::pin(execute_for(os, proc, var, words, body)).await,
        Item::Case { word, arms } => Box::pin(execute_case(os, proc, word, arms)).await,
        Item::Conditional(terms) => {
            let exit = Box::pin(execute_conditional(os, proc, terms)).await;
            if std::mem::take(&mut proc.nounset_error) {
                return Err(ControlFlow::Exit(exit));
            }
            Ok(exit)
        }
        Item::Function { name, body } => {
            proc.set_function(name, body.clone());
            Ok(0)
        }
        Item::CompoundPipeline {
            compound,
            tail,
            negated,
        } => {
            // Capture the compound command's output, then pipe it as
            // stdin into the tail pipeline.
            let compound_cl = vec![(*compound.clone(), None)];
            let mut sub = proc.fork();
            proc.transfer_fd(STDIN, &mut sub);
            let os2 = os.clone();

            let (tx, rx) = os::pipe(64);
            let mut tasks = ForegroundTasks::new(os.as_ref(), proc);
            let handle = tokio::task::spawn_local(async move {
                let (output, result) =
                    Box::pin(run_capturing_status(os2, &mut sub, &compound_cl)).await;
                if !output.is_empty() {
                    let _ = tx.send(Bytes::from(output.into_bytes())).await;
                }
                (
                    captured_status(result, sub.last_exit),
                    std::mem::take(&mut sub.captured_stderr),
                    take_stdin(&mut sub),
                )
            });
            tasks.own(&handle);

            // Set stdin on proc so the tail pipeline inherits it.
            proc.set_channel_reader(STDIN, rx);
            let mut exit = execute_pipeline(os, proc, tail).await;
            // The tail is a pipeline stage, so `exit` in it ends only that stage.
            proc.pending_exit = false;
            let (compound_exit, mut stderr, unread) = handle.await.unwrap_or_default();
            // The compound's stderr is not piped; pass it on without dropping any,
            // except a limit message that this process will report itself.
            if let Some(msg) = proc.check_limits()
                && stderr.ends_with(&format!("{msg}\n"))
            {
                stderr.truncate(stderr.len() - msg.len() - 1);
            }
            if !stderr.is_empty() {
                if let Some(tx) = proc.take_err_tx() {
                    let _ = tx.send(bytes::Bytes::from(stderr)).await;
                    proc.set_err_tx(tx);
                } else {
                    proc.write_stderr(&stderr);
                }
            }
            proc.close(STDIN);
            give_stdin(proc, unread);
            stop_at_deadline(proc)?;
            if proc.opt_pipefail && exit == 0 {
                exit = compound_exit;
            }
            if *negated {
                exit = if exit == 0 { 1 } else { 0 };
            }
            Ok(exit)
        }
        Item::CompoundRedirect { item, redirects } => {
            let mut expanded = Vec::new();
            for redir in redirects {
                let target = match redir {
                    Redirect::Write(_, w)
                    | Redirect::Append(_, w)
                    | Redirect::Read(_, w)
                    | Redirect::ReadWrite(_, w)
                    | Redirect::Clobber(_, w)
                    | Redirect::DupWrite(_, w)
                    | Redirect::DupRead(_, w) => expand_word(os.clone(), proc, w).await,
                    Redirect::HereDoc(..) => String::new(),
                };
                expanded.push((redir.clone(), target));
            }
            if let Some(msg) = proc.check_limits() {
                proc.err_msg(msg);
                return Err(ControlFlow::Exit(1));
            }
            // For stdin redirects, apply to proc so inner commands can read
            let mut stdin_expanded = Vec::new();
            let mut stdout_expanded = Vec::new();
            for (redir, target) in &expanded {
                match redir {
                    Redirect::Read(..)
                    | Redirect::ReadWrite(..)
                    | Redirect::DupRead(..)
                    | Redirect::HereDoc(..) => stdin_expanded.push((redir.clone(), target.clone())),
                    _ => stdout_expanded.push((redir.clone(), target.clone())),
                }
            }
            // Apply stdin redirects to proc
            let mut aside = SetAside::new(proc);
            if !stdin_expanded.is_empty() {
                aside.fd(STDIN);
                if let Err(msg) = apply_redirects(&os, aside.proc, &stdin_expanded).await {
                    drop(aside);
                    let msg = format!("strands-shell: {msg}\n");
                    Box::pin(write_caller(proc, STDERR, msg)).await;
                    // The here-document is expanded in this shell, so its error stops the script.
                    if std::mem::take(&mut proc.nounset_error) {
                        return Err(ControlFlow::Exit(2));
                    }
                    return Ok(1);
                }
            }
            // For stdout/stderr redirects, capture output and write to target
            if !stdout_expanded.is_empty() {
                // Open the targets before the body runs. fd 1 and fd 2 each end at one sink,
                // decided by the redirects in order.
                let mut sinks = [GroupSink::Stdout, GroupSink::Stderr];
                let mut writers = Vec::new();
                let mut failure = None;
                for (redir, target) in &stdout_expanded {
                    let index = match redir {
                        Redirect::Write(fd, _)
                        | Redirect::Append(fd, _)
                        | Redirect::Clobber(fd, _)
                        | Redirect::DupWrite(fd, _) => match *fd {
                            STDOUT => 0,
                            STDERR => 1,
                            _ => continue,
                        },
                        _ => continue,
                    };
                    let dup_to_file =
                        matches!(redir, Redirect::DupWrite(STDOUT, _)) && names_file(target);
                    if let Redirect::DupWrite(_, word) = redir
                        && dup_to_file
                        && splits(aside.proc, word, target)
                    {
                        failure = Some(format!("strands-shell: {target}: ambiguous redirect\n"));
                        break;
                    }
                    if matches!(redir, Redirect::DupWrite(..)) && !dup_to_file {
                        sinks[index] = match target.as_str() {
                            "1" => sinks[0],
                            "2" => sinks[1],
                            _ => continue,
                        };
                        continue;
                    }
                    let flags = match redir {
                        Redirect::Append(..) => OpenFlags::append(),
                        _ => OpenFlags::write(),
                    };
                    match os.open(aside.proc, target, flags).await {
                        Ok(fd) => {
                            if let Ok(w) = aside.proc.take_writer(fd) {
                                sinks[index] = GroupSink::File(writers.len());
                                if dup_to_file {
                                    sinks[1] = sinks[0];
                                }
                                writers.push((target, w, String::new()));
                            }
                        }
                        Err(e) => {
                            failure = Some(format!("strands-shell: {target}: {e}\n"));
                            break;
                        }
                    }
                }
                if let Some(msg) = failure {
                    drop(aside);
                    Box::pin(write_caller(proc, STDERR, msg)).await;
                    return Ok(1);
                }
                // A redirected stream is captured while the body runs, even when the caller
                // installed a writer on it.
                let unredirected = [GroupSink::Stdout, GroupSink::Stderr];
                for ((fd, sink), default) in
                    [STDOUT, STDERR].into_iter().zip(sinks).zip(unredirected)
                {
                    if sink != default {
                        aside.fd(fd);
                    }
                }
                aside.capture();
                let inner_cl = vec![(*item.clone(), None)];
                let (captured, result) =
                    Box::pin(run_capturing_status(os.clone(), aside.proc, &inner_cl)).await;
                let (_, stderr_text) = aside.finish();
                for (sink, text) in [(sinks[0], captured), (sinks[1], stderr_text)] {
                    match sink {
                        GroupSink::Stdout => Box::pin(write_caller(proc, STDOUT, text)).await,
                        GroupSink::Stderr => Box::pin(write_caller(proc, STDERR, text)).await,
                        GroupSink::File(index) => writers[index].2.push_str(&text),
                    }
                }
                for (target, mut w, text) in writers {
                    if let Err(e) = w.write_all(text.as_bytes()).await {
                        let msg = format!("strands-shell: {target}: {e}\n");
                        Box::pin(write_caller(proc, STDERR, msg)).await;
                        proc.last_exit = 1;
                    }
                }
                // Yield to let write-back tasks flush
                tokio::task::yield_now().await;
                let exit = settle_host_writes(proc, proc.last_exit).await;
                result.map(|_| exit)
            } else {
                let result = Box::pin(execute_item(os, aside.proc, item)).await;
                drop(aside);
                result
            }
        }
    }
}

/// Where one of a redirected group's two output streams ends.
#[derive(Clone, Copy, PartialEq)]
enum GroupSink {
    Stdout,
    Stderr,
    /// The writer at this index among the group's opened targets.
    File(usize),
}

async fn execute_if(
    os: Arc<dyn Kernel>,
    proc: &mut Process,
    branches: &[(parser::CommandLine, parser::CommandLine)],
    else_body: Option<&parser::CommandLine>,
) -> Result<i32, ControlFlow> {
    for (cond, body) in branches {
        // Condition is a "tested" context — suppress errexit
        let saved = proc.opt_errexit;
        proc.opt_errexit = false;
        let exit = execute_command_line_inner(os.clone(), proc, cond).await;
        proc.opt_errexit = saved;
        let exit = exit?;
        proc.last_exit = exit;
        if exit == 0 {
            return execute_command_line_inner(os.clone(), proc, body).await;
        }
    }
    if let Some(body) = else_body {
        return execute_command_line_inner(os.clone(), proc, body).await;
    }
    Ok(0)
}

async fn execute_while(
    os: Arc<dyn Kernel>,
    proc: &mut Process,
    condition: &parser::CommandLine,
    body: &parser::CommandLine,
    invert: bool, // true for `until`
) -> Result<i32, ControlFlow> {
    let mut last_exit = 0;
    loop {
        // Condition is a "tested" context — suppress errexit
        let saved = proc.opt_errexit;
        proc.opt_errexit = false;
        let cond = execute_command_line_inner(os.clone(), proc, condition).await;
        proc.opt_errexit = saved;
        let cond_exit = match cond {
            Ok(cond_exit) => cond_exit,
            // Control flow in a condition ends its loop, or leaves it.
            Err(control) => {
                loop_control(control)?;
                break;
            }
        };
        proc.last_exit = cond_exit;
        let should_run = if invert {
            cond_exit != 0
        } else {
            cond_exit == 0
        };
        if !should_run {
            break;
        }
        match execute_command_line_inner(os.clone(), proc, body).await {
            Ok(exit) => last_exit = exit,
            Err(control) => {
                if !loop_control(control)? {
                    break;
                }
            }
        }
    }
    Ok(last_exit)
}

async fn execute_for(
    os: Arc<dyn Kernel>,
    proc: &mut Process,
    var: &str,
    words: &[Word],
    body: &parser::CommandLine,
) -> Result<i32, ControlFlow> {
    let expanded = expand_words(os.clone(), proc, words).await;
    let mut last_exit = 0;
    for val in &expanded {
        proc.set_env(var, val);
        match execute_command_line_inner(os.clone(), proc, body).await {
            Ok(exit) => last_exit = exit,
            Err(control) => {
                if !loop_control(control)? {
                    break;
                }
            }
        }
    }
    Ok(last_exit)
}

async fn execute_case(
    os: Arc<dyn Kernel>,
    proc: &mut Process,
    word: &Word,
    arms: &[parser::CaseArm],
) -> Result<i32, ControlFlow> {
    let value = expand_word(os.clone(), proc, word).await;
    for arm in arms {
        let mut matched = false;
        for pat in &arm.patterns {
            let pattern = expand_pattern(os.clone(), proc, pat).await;
            if case_match(&pattern, &value) {
                matched = true;
                break;
            }
        }
        if matched {
            return execute_command_line_inner(os, proc, &arm.body).await;
        }
    }
    Ok(0)
}

/// A syntax error in `[[ ... ]]`, reported with status 2.
struct ConditionalSyntax(String);

type ConditionalResult<'a> = Pin<Box<dyn Future<Output = Result<bool, ConditionalSyntax>> + 'a>>;

/// Evaluate `[[ ... ]]`, expanding each operand only when the evaluation reaches it.
async fn execute_conditional(os: Arc<dyn Kernel>, proc: &mut Process, terms: &[CondTerm]) -> i32 {
    if terms.iter().any(|term| is_cond_operator(Some(term), "=~")) {
        proc.err_msg("strands-shell: [[: `=~` is not supported");
        return 2;
    }
    let mut pos = 0;
    let result = conditional_or(os, proc, terms, &mut pos, 0).await;
    if proc.nounset_error {
        return 2;
    }
    match result {
        Ok(_) if pos < terms.len() => {
            proc.err_msg(&format!(
                "strands-shell: [[: unexpected `{}`",
                cond_term_text(&terms[pos])
            ));
            2
        }
        Ok(true) => 0,
        Ok(false) => 1,
        Err(ConditionalSyntax(message)) => {
            proc.err_msg(&format!("strands-shell: [[: {message}"));
            2
        }
    }
}

fn cond_term_text(term: &CondTerm) -> String {
    match term {
        CondTerm::Operator(op) => op.clone(),
        CondTerm::Operand(word) => parser::word_to_str(word).unwrap_or_default(),
    }
}

fn is_cond_operator(term: Option<&CondTerm>, operator: &str) -> bool {
    matches!(term, Some(CondTerm::Operator(op)) if op == operator)
}

/// The text of an operand, or of an operator word read in operand position.
async fn cond_operand(os: Arc<dyn Kernel>, proc: &mut Process, term: &CondTerm) -> String {
    match term {
        CondTerm::Operator(op) => op.clone(),
        CondTerm::Operand(word) => expand_word(os, proc, word).await,
    }
}

/// The right side of `==` or `!=` as a pattern, with its quoted parts escaped.
async fn cond_pattern(os: Arc<dyn Kernel>, proc: &mut Process, term: &CondTerm) -> String {
    let CondTerm::Operand(word) = term else {
        return cond_operand(os, proc, term).await;
    };
    expand_pattern(os, proc, word).await
}

/// Expand a pattern word, backslash-escaping glob characters that came from quotes
/// so they match literally under [`escaped_glob_match`].
async fn expand_pattern(os: Arc<dyn Kernel>, proc: &mut Process, word: &Word) -> String {
    let mut pattern = String::new();
    if parser::is_array_literal(word) {
        refuse_array(proc);
        return pattern;
    }
    for part in word {
        let mut text = String::new();
        expand_part(os.clone(), proc, part, &mut text).await;
        if matches!(
            part,
            WordPart::SingleQuoted(_) | WordPart::DoubleQuoted(_) | WordPart::Tilde(_)
        ) {
            for ch in text.chars() {
                if "\\*?[]!^-".contains(ch) {
                    pattern.push('\\');
                }
                pattern.push(ch);
            }
        } else if matches!(part, WordPart::Literal(_)) {
            // The parser already consumed escapes here, so any backslash left is literal.
            pattern.push_str(&text.replace('\\', "\\\\"));
        } else {
            pattern.push_str(&text);
        }
    }
    pattern
}

/// The depth inside a `(` that `depth` others are open around, or an error over the limit.
fn cond_open_paren(depth: usize) -> Result<usize, ConditionalSyntax> {
    if depth == MAX_EXPRESSION_NESTING {
        return Err(ConditionalSyntax("too many parentheses".into()));
    }
    Ok(depth + 1)
}

fn conditional_or<'a>(
    os: Arc<dyn Kernel>,
    proc: &'a mut Process,
    terms: &'a [CondTerm],
    pos: &'a mut usize,
    depth: usize,
) -> ConditionalResult<'a> {
    Box::pin(async move {
        let mut result = conditional_and(os.clone(), proc, terms, pos, depth).await?;
        while is_cond_operator(terms.get(*pos), "||") {
            *pos += 1;
            if result {
                skip_conditional_and(terms, pos, depth)?;
            } else {
                result = conditional_and(os.clone(), proc, terms, pos, depth).await?;
            }
        }
        Ok(result)
    })
}

fn conditional_and<'a>(
    os: Arc<dyn Kernel>,
    proc: &'a mut Process,
    terms: &'a [CondTerm],
    pos: &'a mut usize,
    depth: usize,
) -> ConditionalResult<'a> {
    Box::pin(async move {
        let mut result = conditional_not(os.clone(), proc, terms, pos, depth).await?;
        while is_cond_operator(terms.get(*pos), "&&") {
            *pos += 1;
            if result {
                result = conditional_not(os.clone(), proc, terms, pos, depth).await?;
            } else {
                skip_conditional_not(terms, pos, depth)?;
            }
        }
        Ok(result)
    })
}

fn conditional_not<'a>(
    os: Arc<dyn Kernel>,
    proc: &'a mut Process,
    terms: &'a [CondTerm],
    pos: &'a mut usize,
    depth: usize,
) -> ConditionalResult<'a> {
    Box::pin(async move {
        let mut negated = false;
        while is_cond_operator(terms.get(*pos), "!") {
            *pos += 1;
            negated = !negated;
        }
        Ok(conditional_primary(os, proc, terms, pos, depth).await? != negated)
    })
}

/// The binary operator at `pos + 1`, when a primary there is binary.
fn cond_binary_operator(terms: &[CondTerm], pos: usize) -> Option<&str> {
    match terms.get(pos + 1) {
        Some(CondTerm::Operator(op))
            if terms.get(pos + 2).is_some()
                && (matches!(op.as_str(), "==" | "=" | "!=" | "=~")
                    || crate::builtins::is_binary_op(op)) =>
        {
            Some(op)
        }
        _ => None,
    }
}

/// The unary operator at `pos`, when a primary there is unary.
fn cond_unary_operator(terms: &[CondTerm], pos: usize) -> Option<&str> {
    match terms.get(pos) {
        Some(CondTerm::Operator(op))
            if terms.get(pos + 1).is_some() && (op == "-v" || crate::builtins::is_unary_op(op)) =>
        {
            Some(op)
        }
        _ => None,
    }
}

fn conditional_primary<'a>(
    os: Arc<dyn Kernel>,
    proc: &'a mut Process,
    terms: &'a [CondTerm],
    pos: &'a mut usize,
    depth: usize,
) -> ConditionalResult<'a> {
    Box::pin(async move {
        let Some(first) = terms.get(*pos) else {
            return Err(ConditionalSyntax("expected an operand".into()));
        };
        // After an expansion error the result so far is not real, so evaluate no more.
        if proc.nounset_error {
            return Err(ConditionalSyntax(String::new()));
        }
        if is_cond_operator(Some(first), "(") {
            let depth = cond_open_paren(depth)?;
            *pos += 1;
            let result = conditional_or(os, proc, terms, pos, depth).await?;
            if !is_cond_operator(terms.get(*pos), ")") {
                return Err(ConditionalSyntax("expected `)`".into()));
            }
            *pos += 1;
            return Ok(result);
        }
        if let Some(op) = cond_binary_operator(terms, *pos) {
            let right = &terms[*pos + 2];
            *pos += 3;
            let left = cond_operand(os.clone(), proc, first).await;
            if matches!(op, "==" | "=" | "!=") {
                let pattern = cond_pattern(os.clone(), proc, right).await;
                return Ok(escaped_glob_match(&pattern, &left) == (op != "!="));
            }
            let right = cond_operand(os.clone(), proc, right).await;
            return Ok(match op {
                "-eq" | "-ne" | "-lt" | "-le" | "-gt" | "-ge" => {
                    let (a, b) = (eval_arith(proc, &left), eval_arith(proc, &right));
                    crate::builtins::eval_binary(
                        &a.to_string(),
                        op,
                        &b.to_string(),
                        os.as_ref(),
                        proc,
                    )
                    .await
                }
                _ => crate::builtins::eval_binary(&left, op, &right, os.as_ref(), proc).await,
            });
        }
        if let Some(op) = cond_unary_operator(terms, *pos) {
            let operand = cond_operand(os.clone(), proc, &terms[*pos + 1]).await;
            *pos += 2;
            return Ok(if op == "-v" {
                proc.get_env(&operand).is_some()
            } else {
                crate::builtins::eval_unary(op, &operand, os.as_ref(), proc).await
            });
        }
        *pos += 1;
        Ok(!cond_operand(os, proc, first).await.is_empty())
    })
}

/// Step past an `||` operand that the evaluation skips, expanding nothing.
fn skip_conditional_and(
    terms: &[CondTerm],
    pos: &mut usize,
    depth: usize,
) -> Result<(), ConditionalSyntax> {
    skip_conditional_not(terms, pos, depth)?;
    while is_cond_operator(terms.get(*pos), "&&") {
        *pos += 1;
        skip_conditional_not(terms, pos, depth)?;
    }
    Ok(())
}

/// Step past an `&&` operand that the evaluation skips, expanding nothing.
fn skip_conditional_not(
    terms: &[CondTerm],
    pos: &mut usize,
    depth: usize,
) -> Result<(), ConditionalSyntax> {
    while is_cond_operator(terms.get(*pos), "!") {
        *pos += 1;
    }
    if is_cond_operator(terms.get(*pos), "(") {
        let depth = cond_open_paren(depth)?;
        *pos += 1;
        skip_conditional_and(terms, pos, depth)?;
        while is_cond_operator(terms.get(*pos), "||") {
            *pos += 1;
            skip_conditional_and(terms, pos, depth)?;
        }
        if !is_cond_operator(terms.get(*pos), ")") {
            return Err(ConditionalSyntax("expected `)`".into()));
        }
        *pos += 1;
        return Ok(());
    }
    if terms.get(*pos).is_none() {
        return Err(ConditionalSyntax("expected an operand".into()));
    }
    *pos += if cond_binary_operator(terms, *pos).is_some() {
        3
    } else if cond_unary_operator(terms, *pos).is_some() {
        2
    } else {
        1
    };
    Ok(())
}

/// Match a case pattern built by [`expand_pattern`].
fn case_match(pattern: &str, value: &str) -> bool {
    escaped_glob_match(pattern, value)
}

/// Glob matching where a backslash makes the next pattern byte literal.
fn escaped_glob_match(pattern: &str, value: &str) -> bool {
    glob_match_with(pattern.as_bytes(), value.as_bytes(), true, None)
}

fn glob_match(pat: &[u8], val: &[u8]) -> bool {
    glob_match_with(pat, val, false, None)
}

/// With `proc`, a long match returns false once a limit is reached.
fn glob_match_with(pat: &[u8], val: &[u8], escapes: bool, proc: Option<&Process>) -> bool {
    let (mut pi, mut vi) = (0, 0);
    let mut steps = 0_usize;
    let (mut star_p, mut star_v) = (usize::MAX, 0);
    while vi < val.len() {
        steps += 1;
        if steps.is_multiple_of(4096) && proc.is_some_and(|p| p.check_limits().is_some()) {
            return false;
        }
        if escapes && pi + 1 < pat.len() && pat[pi] == b'\\' {
            if pat[pi + 1] == val[vi] {
                pi += 2;
                vi += 1;
            } else if star_p != usize::MAX {
                pi = star_p + 1;
                star_v += 1;
                vi = star_v;
            } else {
                return false;
            }
        } else if pi < pat.len() && pat[pi] == b'[' {
            // Character class
            let (ch, after) = char_at(val, vi);
            if let Some((matched, end)) = glob_bracket(pat, pi, ch, escapes) {
                // A `*` can end inside a character, where no set matches.
                if matched && ch[0] & 0xC0 != 0x80 {
                    pi = end;
                    vi = after;
                } else if star_p != usize::MAX {
                    pi = star_p + 1;
                    star_v += 1;
                    vi = star_v;
                } else {
                    return false;
                }
            } else {
                // Malformed bracket — treat '[' as literal
                if pat[pi] == val[vi] {
                    pi += 1;
                    vi += 1;
                } else if star_p != usize::MAX {
                    pi = star_p + 1;
                    star_v += 1;
                    vi = star_v;
                } else {
                    return false;
                }
            }
        } else if pi < pat.len() && pat[pi] == b'*' {
            star_p = pi;
            star_v = vi;
            pi += 1;
        } else if pi < pat.len() && (pat[pi] == b'?' || pat[pi] == val[vi]) {
            vi = if pat[pi] == b'?' {
                char_at(val, vi).1
            } else {
                vi + 1
            };
            pi += 1;
        } else if star_p != usize::MAX {
            pi = star_p + 1;
            star_v += 1;
            vi = star_v;
        } else {
            return false;
        }
    }
    while pi < pat.len() && pat[pi] == b'*' {
        pi += 1;
    }
    pi == pat.len()
}

/// The bytes of the UTF-8 character at `i`, which sort as characters do, and the index after it.
fn char_at(text: &[u8], i: usize) -> (&[u8], usize) {
    let rest = text[i + 1..].iter().take_while(|&&b| b & 0xC0 == 0x80);
    let end = i + 1 + rest.count();
    (&text[i..end], end)
}

/// Parse a bracket expression `[...]` starting at `pat[start]`.
/// Returns `Some((matched, end_index))` where `end_index` is past the `]`,
/// or `None` if the bracket is malformed (no closing `]`).
fn glob_bracket(pat: &[u8], start: usize, ch: &[u8], escapes: bool) -> Option<(bool, usize)> {
    let mut i = start + 1;
    let negate = i < pat.len() && (pat[i] == b'!' || pat[i] == b'^');
    if negate {
        i += 1;
    }
    // One set member at `i` and the index after it; `\x` is `x` when escapes are on.
    let member = |i: usize| {
        if escapes && pat[i] == b'\\' && i + 1 < pat.len() {
            char_at(pat, i + 1)
        } else {
            char_at(pat, i)
        }
    };
    // First char after `[` (or `[!`) can be `]` as a literal
    let mut matched = false;
    let mut first = true;
    while i < pat.len() {
        if pat[i] == b']' && !first {
            return Some((matched ^ negate, i + 1));
        }
        first = false;
        let (lo, next) = member(i);
        // Range: a-z
        if next + 1 < pat.len() && pat[next] == b'-' && pat[next + 1] != b']' {
            let (hi, end) = member(next + 1);
            matched |= ch >= lo && ch <= hi;
            i = end;
        } else {
            matched |= lo == ch;
            i = next;
        }
    }
    None // no closing ]
}

/// A builtin that runs in the current shell, handled before normal dispatch.
#[derive(Clone, Copy)]
enum Special {
    Eval,
    Source,
    /// `command -v` (`verbose: false`) or `command -V` (`verbose: true`).
    CommandLookup {
        verbose: bool,
    },
}

async fn run_special(
    os: Arc<dyn Kernel>,
    proc: &mut Process,
    special: Special,
    args: Vec<String>,
) -> Result<i32, ControlFlow> {
    match special {
        Special::CommandLookup { verbose } => {
            let mut status = 0;
            for name in &args {
                match lookup_command(&*os, proc, name, true).await {
                    Some(CommandLookup::Builtin) => {
                        if verbose {
                            let label = if is_special(name) {
                                "a special shell builtin"
                            } else {
                                "a shell builtin"
                            };
                            proc.out_msg(&format!("{name} is {label}"));
                        } else {
                            proc.out_msg(name);
                        }
                    }
                    Some(CommandLookup::Function) => {
                        if verbose {
                            proc.out_msg(&format!("{name} is a shell function"));
                        } else {
                            proc.out_msg(name);
                        }
                    }
                    Some(CommandLookup::Path(path)) => proc.out_msg(&path),
                    None => status = 1,
                }
            }
            Ok(status)
        }
        Special::Eval => {
            let code = args.join(" ");
            if code.is_empty() {
                return Ok(0);
            }
            proc.depth += 1;
            let (exit, should_exit) = Box::pin(execute(os, proc, &code)).await;
            proc.depth -= 1;
            if should_exit {
                return Err(ControlFlow::Exit(exit));
            }
            Ok(exit)
        }
        Special::Source => {
            if args.is_empty() {
                proc.err_msg("strands-shell: .: filename argument required");
                return Ok(2);
            }
            let fd = match os.open(proc, &args[0], OpenFlags::read()).await {
                Ok(fd) => fd,
                Err(e) => {
                    proc.err_msg(&format!("strands-shell: .: {}: {e}", args[0]));
                    return Ok(1);
                }
            };
            let mut reader = proc.take_reader(fd).map_err(|e| {
                proc.err_msg(&format!("strands-shell: .: {}: {e}", args[0]));
                ControlFlow::Exit(1)
            })?;
            let content = match os::read_to_string_limited(&mut reader, proc.max_output).await {
                Ok(s) => s,
                Err(e) => {
                    proc.err_msg(&format!("strands-shell: .: {}: {e}", args[0]));
                    return Ok(1);
                }
            };
            let saved_args = if args.len() > 1 {
                Some(std::mem::replace(&mut proc.args, args[1..].to_vec()))
            } else {
                None
            };
            proc.depth += 1;
            let (exit, should_exit) = Box::pin(execute_source_file(
                os.clone(),
                proc,
                &content,
                Some(&args[0]),
            ))
            .await;
            proc.depth -= 1;
            if let Some(saved) = saved_args {
                proc.args = saved;
            }
            if should_exit {
                return Err(ControlFlow::Exit(exit));
            }
            Ok(exit)
        }
    }
}

/// Run a [`Special`] builtin in the current shell with the command's redirections.
async fn run_special_redirected(
    os: Arc<dyn Kernel>,
    proc: &mut Process,
    command: &parser::Command,
    special: Special,
    args: Vec<String>,
) -> Result<i32, ControlFlow> {
    let mut redirects = Vec::new();
    for redir in &command.redirects {
        let target = match redir {
            Redirect::Write(_, word)
            | Redirect::Append(_, word)
            | Redirect::Read(_, word)
            | Redirect::ReadWrite(_, word)
            | Redirect::Clobber(_, word)
            | Redirect::DupWrite(_, word)
            | Redirect::DupRead(_, word) => expand_word(os.clone(), proc, word).await,
            Redirect::HereDoc(..) => String::new(),
        };
        redirects.push((redir.clone(), target));
    }
    if let Some(msg) = proc.check_limits() {
        proc.err_msg(msg);
        return Err(ControlFlow::Exit(1));
    }
    if redirects.is_empty() {
        return run_special(os, proc, special, args).await;
    }
    if proc.nounset_error {
        proc.nounset_error = false;
        return Err(ControlFlow::Exit(2));
    }
    let body_os = os.clone();
    run_redirected(os, proc, &redirects, move |proc| {
        Box::pin(run_special(body_os, proc, special, args))
    })
    .await
    .unwrap_or(Ok(1))
}

/// Run `body` in the current shell with expanded redirections applied to its I/O.
///
/// Returns `None`, without running `body`, when a redirection fails.
async fn run_redirected<F>(
    os: Arc<dyn Kernel>,
    proc: &mut Process,
    redirects: &[(Redirect, String)],
    body: F,
) -> Option<Result<i32, ControlFlow>>
where
    F: for<'p> FnOnce(
        &'p mut Process,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<i32, ControlFlow>> + 'p>,
    >,
{
    // `N<&N` and `N>&N` leave the caller's fd as it is.
    let redirects: Vec<(Redirect, String)> = redirects
        .iter()
        .filter(|(redir, target)| {
            !matches!(redir, Redirect::DupRead(fd, _) | Redirect::DupWrite(fd, _)
                if *target == fd.to_string())
        })
        .cloned()
        .collect();
    // The caller's writers stand for its stdout and stderr, so the redirections apply in order.
    // Channels stand in for a stream the caller captures.
    let mut io_proc = proc.fork();
    let (out_tx, mut out_rx) = os::pipe(64);
    let (err_tx, mut err_rx) = os::pipe(64);
    let stand_ins = [out_tx.clone(), err_tx.clone()];
    for (fd, tx) in [(STDOUT, out_tx), (STDERR, err_tx)] {
        if !proc.inherit_channel_writer(fd, &mut io_proc) {
            io_proc.set_channel_writer(fd, tx);
        }
    }
    if let Err(msg) = apply_redirects(&os, &mut io_proc, &redirects).await {
        // Messages from expanding a here-document come first.
        let pending = std::mem::take(&mut io_proc.captured_stderr);
        drop(io_proc);
        tokio::task::yield_now().await;
        Box::pin(write_caller(
            proc,
            STDERR,
            format!("{pending}strands-shell: {msg}\n"),
        ))
        .await;
        return None;
    }

    let mut aside = SetAside::new(proc);
    if io_proc.has_fd(STDIN) {
        aside.fd(STDIN);
        io_proc.transfer_fd(STDIN, aside.proc);
    }
    aside.fd(STDOUT);
    aside.fd(STDERR);
    aside.err_tx();
    aside.capture();
    // A stream that ends at a writer streams there while the body runs. One that ends at a
    // stand-in is captured, within the output limit, and passed on after the body ends.
    for fd in [STDOUT, STDERR] {
        let streams = io_proc
            .channel_writer(fd)
            .is_some_and(|tx| !stand_ins.iter().any(|stand_in| tx.same_channel(stand_in)));
        if streams {
            io_proc.inherit_channel_writer(fd, aside.proc);
        }
    }
    drop(stand_ins);
    if let Some(tx) = aside.proc.channel_writer(STDERR) {
        aside.proc.set_err_tx(tx);
    }

    let mut result = body(&mut *aside.proc).await;
    let (stdout, stderr) = aside.finish();

    for (fd, text) in [(STDOUT, &stdout), (STDERR, &stderr)] {
        if !text.is_empty()
            && let Ok(mut writer) = io_proc.take_writer(fd)
        {
            let _ = writer.write_all(text.as_bytes()).await;
        }
    }
    drop(io_proc);
    // Closing redirected writers lets the VFS finish any pending writes.
    tokio::task::yield_now().await;

    let mut to_stdout = String::new();
    while let Ok(bytes) = out_rx.try_recv() {
        to_stdout.push_str(&String::from_utf8_lossy(&bytes));
    }
    let mut to_stderr = String::new();
    while let Ok(bytes) = err_rx.try_recv() {
        to_stderr.push_str(&String::from_utf8_lossy(&bytes));
    }
    // A stream that ended at a stand-in goes to the caller's own stdout or stderr.
    if !to_stdout.is_empty() {
        if proc.capture && proc.channel_writer(STDOUT).is_none() {
            let remaining = if proc.max_output > 0 {
                proc.max_output.saturating_sub(proc.captured_output.len())
            } else {
                usize::MAX
            };
            if to_stdout.len() > remaining {
                let end = os::floor_char_boundary(&to_stdout, remaining);
                proc.captured_output.push_str(&to_stdout[..end]);
                proc.err_msg("strands-shell: output size limit exceeded");
                if result.is_ok() {
                    result = Ok(1);
                }
            } else {
                proc.captured_output.push_str(&to_stdout);
            }
        } else {
            Box::pin(write_caller(proc, STDOUT, to_stdout)).await;
        }
    }
    Box::pin(write_caller(proc, STDERR, to_stderr)).await;
    Some(result)
}

/// A process's stdin, stdout, stderr, stderr channel and capture state, set aside while a
/// redirected body runs and put back when dropped, so a cancelled body leaves none of them out.
struct SetAside<'p> {
    proc: &'p mut Process,
    fds: Vec<(os::Fd, Option<TakenFd>)>,
    err_tx: Option<Option<tokio::sync::mpsc::Sender<Bytes>>>,
    capture: Option<(bool, String, String)>,
}

impl<'p> SetAside<'p> {
    fn new(proc: &'p mut Process) -> Self {
        Self {
            proc,
            fds: Vec::new(),
            err_tx: None,
            capture: None,
        }
    }

    /// Take `fd` out of the process.
    fn fd(&mut self, fd: os::Fd) {
        let taken = self.proc.take_fd(fd);
        self.fds.push((fd, taken));
    }

    /// Take the stderr channel out of the process.
    fn err_tx(&mut self) {
        self.err_tx = Some(self.proc.take_err_tx());
    }

    /// Capture output into empty buffers.
    fn capture(&mut self) {
        let capture = std::mem::replace(&mut self.proc.capture, true);
        let output = std::mem::take(&mut self.proc.captured_output);
        let stderr = std::mem::take(&mut self.proc.captured_stderr);
        self.capture = Some((capture, output, stderr));
    }

    /// Put everything back, and return the stdout and stderr captured meanwhile.
    fn finish(self) -> (String, String) {
        let stdout = std::mem::take(&mut self.proc.captured_output);
        let stderr = std::mem::take(&mut self.proc.captured_stderr);
        (stdout, stderr)
    }
}

impl Drop for SetAside<'_> {
    fn drop(&mut self) {
        for (fd, taken) in self.fds.drain(..).rev() {
            self.proc.close(fd);
            if let Some(taken) = taken {
                self.proc.put_fd(fd, taken);
            }
        }
        match self.err_tx.take() {
            Some(Some(tx)) => self.proc.set_err_tx(tx),
            Some(None) => self.proc.clear_err_tx(),
            None => {}
        }
        if let Some((capture, output, stderr)) = self.capture.take() {
            self.proc.capture = capture;
            self.proc.captured_output = output;
            self.proc.captured_stderr = stderr;
        }
    }
}

/// Write `text` to the caller's stdout or stderr channel, waiting for room, or, without one, as
/// [`Process::write_stdout`] or [`Process::write_stderr`] does.
async fn write_caller(proc: &mut Process, fd: os::Fd, text: String) {
    if text.is_empty() {
        return;
    }
    let tx = if fd == STDERR {
        proc.err_channel().or_else(|| proc.channel_writer(STDERR))
    } else {
        proc.channel_writer(STDOUT)
    };
    match tx {
        Some(tx) => {
            let _ = tx.send(Bytes::from(text)).await;
        }
        None if fd == STDERR => proc.write_stderr(&text),
        None => proc.write_stdout(&text),
    }
}

/// Print xtrace for a command about to execute.
fn xtrace(proc: &mut Process, args: &[String]) {
    if !proc.opt_xtrace {
        return;
    }
    let ps4 = proc.env.get("PS4").cloned().unwrap_or_default();
    let prefix = if ps4.is_empty() {
        "+ ".to_string()
    } else {
        ps4
    };
    proc.err_msg(&format!("{prefix}{}", args.join(" ")));
}

/// Whether `name` is a builtin that [`execute_pipeline_checked`] runs, rather than one in
/// [`builtins::lookup`].
fn runs_in_executor(name: &str) -> bool {
    matches!(
        name,
        "break" | "continue" | "exit" | "return" | "eval" | "." | "source" | "exec" | "command"
    )
}

/// Execute a pipeline, checking for break/continue/exit builtins.
async fn execute_pipeline_checked(
    os: Arc<dyn Kernel>,
    proc: &mut Process,
    pipeline: &[parser::Command],
) -> Result<i32, ControlFlow> {
    // Check for break/continue/exit/eval/exec/./command before running
    if pipeline.len() == 1 && !pipeline[0].args.is_empty() {
        let name_word = &pipeline[0].args[0];
        if let Some(name) = parser::word_to_str(name_word) {
            // `builtin NAME` for a builtin handled below drops the prefix and runs NAME.
            if name == "builtin"
                && pipeline[0]
                    .args
                    .get(1)
                    .and_then(parser::word_to_str)
                    .is_some_and(|inner| runs_in_executor(&inner))
            {
                let unprefixed = parser::Command {
                    env: pipeline[0].env.clone(),
                    args: pipeline[0].args[1..].to_vec(),
                    redirects: pipeline[0].redirects.clone(),
                };
                return Box::pin(execute_pipeline_checked(os, proc, &[unprefixed])).await;
            }
            match name.as_str() {
                "break" => {
                    let n = get_numeric_arg(os.clone(), proc, pipeline).await;
                    return Err(ControlFlow::Break(n));
                }
                "continue" => {
                    let n = get_numeric_arg(os.clone(), proc, pipeline).await;
                    return Err(ControlFlow::Continue(n));
                }
                "exit" => {
                    let n = if pipeline[0].args.len() > 1 {
                        let args = expand_words(os.clone(), proc, &pipeline[0].args[1..]).await;
                        // The arg can expand to nothing (e.g. `exit $UNSET`),
                        // so index defensively rather than `args[0]`.
                        args.first().and_then(|s| s.parse().ok()).unwrap_or(1)
                    } else {
                        proc.last_exit
                    };
                    // An expansion error in the argument stops the shell, as in any other command.
                    if std::mem::take(&mut proc.nounset_error) {
                        return Err(ControlFlow::Exit(2));
                    }
                    return Err(ControlFlow::Exit(n));
                }
                "return" => {
                    let n = if pipeline[0].args.len() > 1 {
                        let args = expand_words(os.clone(), proc, &pipeline[0].args[1..]).await;
                        args.first().and_then(|s| s.parse().ok()).unwrap_or(1)
                    } else {
                        proc.last_exit
                    };
                    return Err(ControlFlow::Return(n));
                }
                "eval" => {
                    let args = expand_words(os.clone(), proc, &pipeline[0].args[1..]).await;
                    xtrace(proc, &[&["eval".into()], &args[..]].concat());
                    return run_special_redirected(os, proc, &pipeline[0], Special::Eval, args)
                        .await;
                }
                "." | "source" => {
                    let args = expand_words(os.clone(), proc, &pipeline[0].args[1..]).await;
                    xtrace(proc, &[&[".".into()], &args[..]].concat());
                    return run_special_redirected(os, proc, &pipeline[0], Special::Source, args)
                        .await;
                }
                "exec" => {
                    let args = expand_words(os.clone(), proc, &pipeline[0].args[1..]).await;
                    if args.is_empty() {
                        // `exec` with no command applies redirects to this shell, so later
                        // commands see them. The session process has no fd 1 or 2 of its
                        // own, so output redirects stay no-ops until that is supported.
                        // Only stdin is applied (`exec < file`, `exec <<EOF`).
                        let mut redirs = Vec::new();
                        for r in &pipeline[0].redirects {
                            let (word, expanded) = match r {
                                Redirect::Write(_, w)
                                | Redirect::Append(_, w)
                                | Redirect::Read(_, w)
                                | Redirect::ReadWrite(_, w)
                                | Redirect::Clobber(_, w)
                                | Redirect::DupWrite(_, w)
                                | Redirect::DupRead(_, w) => {
                                    (r.clone(), expand_word(os.clone(), proc, w).await)
                                }
                                Redirect::HereDoc(..) => (r.clone(), String::new()),
                            };
                            redirs.push((word, expanded));
                        }
                        redirs.retain(|(r, _)| {
                            matches!(
                                r,
                                Redirect::Read(0, _)
                                    | Redirect::ReadWrite(0, _)
                                    | Redirect::HereDoc(0, ..)
                            )
                        });
                        if let Err(msg) = apply_redirects(&os, proc, &redirs).await {
                            proc.err_msg(&format!("strands-shell: exec: {msg}"));
                            if std::mem::take(&mut proc.nounset_error) {
                                return Err(ControlFlow::Exit(2));
                            }
                            return Ok(1);
                        }
                        return Ok(0);
                    }
                    // exec with args — run the command, then exit. The args are
                    // already expanded, so pass them as single-quoted words to keep
                    // substitutions from running a second time.
                    let fake_cmd = parser::Command {
                        env: pipeline[0].env.clone(),
                        args: args
                            .into_iter()
                            .map(|a| vec![WordPart::SingleQuoted(a)])
                            .collect(),
                        redirects: pipeline[0].redirects.clone(),
                    };
                    let exit = execute_pipeline(os, proc, &[fake_cmd]).await;
                    proc.pending_exit = false;
                    return Err(ControlFlow::Exit(exit));
                }
                "command" => {
                    if pipeline[0].args.len() < 2 {
                        return Ok(0);
                    }
                    let args = expand_words(os.clone(), proc, &pipeline[0].args[1..]).await;
                    if args.first().map(|s| s.as_str()) == Some("-v")
                        || args.first().map(|s| s.as_str()) == Some("-V")
                    {
                        let verbose = args[0] == "-V";
                        let names = args[1..].to_vec();
                        let special = Special::CommandLookup { verbose };
                        return run_special_redirected(os, proc, &pipeline[0], special, names)
                            .await;
                    }
                    // `command name args...` — run name bypassing functions. The args are
                    // already expanded, so pass them single-quoted, as `exec` does.
                    let fake_cmd = parser::Command {
                        env: pipeline[0].env.clone(),
                        args: args
                            .into_iter()
                            .map(|a| vec![WordPart::SingleQuoted(a)])
                            .collect(),
                        redirects: pipeline[0].redirects.clone(),
                    };
                    proc.skip_function = true;
                    let exit = execute_pipeline(os, proc, &[fake_cmd]).await;
                    proc.pending_exit = false;
                    stop_at_deadline(proc)?;
                    return Ok(exit);
                }
                _ => {}
            }
        }
    }
    let exit = execute_pipeline(os, proc, pipeline).await;
    // nounset errors and `exit` inside a function are fatal — abort the shell
    let function_exited = std::mem::take(&mut proc.pending_exit);
    stop_at_deadline(proc)?;
    if std::mem::take(&mut proc.nounset_error) {
        return Err(ControlFlow::Exit(2));
    }
    if function_exited {
        return Err(ControlFlow::Exit(exit));
    }
    Ok(exit)
}

/// Stop the command list when a pipeline already reported the deadline.
fn stop_at_deadline(proc: &Process) -> Result<(), ControlFlow> {
    if proc.deadline_stop {
        return Err(ControlFlow::Exit(1));
    }
    Ok(())
}

/// Get the optional numeric argument for break/continue (default 1).
async fn get_numeric_arg(
    os: Arc<dyn Kernel>,
    proc: &mut Process,
    pipeline: &[parser::Command],
) -> i32 {
    if pipeline[0].args.len() > 1 {
        let args = expand_words(os, proc, &pipeline[0].args[1..]).await;
        // The count can expand to nothing (e.g. `break $UNSET`); default to 1.
        args.first()
            .and_then(|s| s.parse().ok())
            .unwrap_or(1)
            .max(1)
    } else {
        1
    }
}

async fn execute_pipeline(
    os: Arc<dyn Kernel>,
    shell_proc: &mut Process,
    pipeline: &[parser::Command],
) -> i32 {
    let capture = shell_proc.capture;
    let (exit, output) = run_pipeline(os, shell_proc, pipeline, capture).await;
    let exit = settle_host_writes(shell_proc, exit).await;
    if capture {
        if shell_proc.max_output > 0
            && shell_proc.captured_output.len() + output.len() > shell_proc.max_output
        {
            let remaining = shell_proc
                .max_output
                .saturating_sub(shell_proc.captured_output.len());
            let end = os::floor_char_boundary(&output, remaining);
            shell_proc.captured_output.push_str(&output[..end]);
            if !shell_proc.output_limit_reported() {
                shell_proc.err_msg("strands-shell: output size limit exceeded");
            }
            return 1;
        }
        shell_proc.captured_output.push_str(&output);
    }
    exit
}

async fn execute_pipeline_capture(
    os: Arc<dyn Kernel>,
    shell_proc: &mut Process,
    pipeline: &[parser::Command],
) -> (i32, String) {
    let (exit, output) = run_pipeline(os, shell_proc, pipeline, true).await;
    (settle_host_writes(shell_proc, exit).await, output)
}

/// Wait for the host writes that the finished command closed, and fail it if one failed.
async fn settle_host_writes(proc: &mut Process, exit: i32) -> i32 {
    let failures = proc.settle_host_writes().await;
    for failure in &failures {
        proc.err_msg(&format!("strands-shell: {failure}"));
    }
    if failures.is_empty() || exit != 0 {
        exit
    } else {
        1
    }
}

/// Whether Shell runs `name` itself rather than through the command fallback.
fn runs_in_shell(proc: &Process, name: &str, skip_function: bool) -> bool {
    builtins::lookup(name).is_some()
        || (!skip_function && proc.get_function(name).is_some())
        || commands::lookup(name).is_some()
        || name == "lash"
        || name == "sh"
}

/// Status of a command that ran but whose status the kernel could not record.
const RECORD_FAILURE_STATUS: i32 = 125;

/// A command the kernel allowed, reported as dropped unless its status is reported.
struct CheckedCommand {
    os: Arc<dyn Kernel>,
    request: Option<CommandRequest>,
}

impl Drop for CheckedCommand {
    fn drop(&mut self) {
        if let Some(request) = self.request.take() {
            self.os.command_dropped(&request);
        }
    }
}

/// Report a checked command's status to the kernel, and return the status the stage ends with.
async fn report_finished(
    os: &dyn Kernel,
    proc: &mut Process,
    command: Option<CheckedCommand>,
    status: i32,
) -> i32 {
    let Some(request) = command.and_then(|mut command| command.request.take()) else {
        return status;
    };
    match os.command_finished(&request, status).await {
        Ok(()) => status,
        Err(e) => {
            proc.err_msg(&format!(
                "strands-shell: {}: finished with status {status}, but the kernel could not record it: {e}",
                request.program()
            ));
            RECORD_FAILURE_STATUS
        }
    }
}

/// Whether the target of `>&target` names a file rather than an fd: not `N`, `-`, `N-` or `-…`.
fn names_file(target: &str) -> bool {
    let fd = target.strip_suffix('-').unwrap_or(target);
    !target.starts_with('-') && !fd.bytes().all(|b| b.is_ascii_digit())
}

/// Whether an unquoted expansion in `word` leaves IFS characters in `target`, which bash would
/// field-split. Refusing it keeps `v=" 2"; >&$v` and `v="a b"; >&$v` from creating files.
fn splits(proc: &Process, word: &Word, target: &str) -> bool {
    let ifs = proc.env.get("IFS").map_or(" \t\n", String::as_str);
    word.iter().any(|part| {
        matches!(
            part,
            WordPart::Var(_)
                | WordPart::VarOp(..)
                | WordPart::DollarParen(_)
                | WordPart::Backtick(_)
        )
    }) && target.chars().any(|c| ifs.contains(c))
}

/// Whether `redirects` replace stdin, other than `0<&0`.
fn replaces_stdin(redirects: &[(Redirect, String)]) -> bool {
    redirects.iter().any(|(redirect, target)| match redirect {
        Redirect::Read(0, _) | Redirect::ReadWrite(0, _) | Redirect::HereDoc(0, ..) => true,
        Redirect::DupRead(0, _) => target != "0",
        _ => false,
    })
}

/// Take stdin out of `proc`, to give back with [`give_stdin`].
fn take_stdin(proc: &mut Process) -> Option<TakenFd> {
    proc.take_fd(STDIN)
}

/// Give `stdin` back to `proc`, if there is one.
fn give_stdin(proc: &mut Process, stdin: Option<TakenFd>) {
    if let Some(stdin) = stdin {
        proc.put_fd(STDIN, stdin);
    }
}

/// Run `body` as a pipeline stage on `child`, then send the stdin it left unread through `back`.
fn run_stage(
    back: Option<tokio::sync::oneshot::Sender<Option<TakenFd>>>,
    child: Process,
    body: impl std::future::Future<Output = i32>,
) -> impl std::future::Future<Output = i32> {
    let body = Box::pin(body);
    CURRENT_PROCESS.scope(RefCell::new(child), async move {
        let code = body.await;
        if let Some(back) = back {
            let _ = back.send(CURRENT_PROCESS.with(|p| take_stdin(&mut p.borrow_mut())));
        }
        code
    })
}

async fn run_pipeline(
    os: Arc<dyn Kernel>,
    shell_proc: &mut Process,
    pipeline: &[parser::Command],
    capture: bool,
) -> (i32, String) {
    shell_proc.deadline_stop = false;
    let skip_function = std::mem::take(&mut shell_proc.skip_function);
    let len = pipeline.len();
    let mut tasks = ForegroundTasks::new(os.as_ref(), shell_proc);

    if shell_proc.max_pipeline > 0 && len > shell_proc.max_pipeline {
        shell_proc.err_msg("strands-shell: pipeline too long");
        return (1, String::new());
    }

    // Expand all args/env/redirects up front
    let mut expanded_args: Vec<Vec<String>> = Vec::with_capacity(len);
    let mut expanded_env: Vec<Vec<(String, String)>> = Vec::with_capacity(len);
    let mut expanded_redirects: Vec<Vec<(Redirect, String)>> = Vec::with_capacity(len);

    shell_proc.last_subst_status = None;
    // A substitution in a later stage does not read the caller's stdin.
    let mut held_stdin = None;
    for (i, cmd) in pipeline.iter().enumerate() {
        if i == 1 {
            held_stdin = take_stdin(shell_proc);
        }
        expanded_args.push(expand_words(os.clone(), shell_proc, &cmd.args).await);
        let mut env = Vec::new();
        for (k, v) in &cmd.env {
            let key = expand_word(os.clone(), shell_proc, k).await;
            let value = expand_word(os.clone(), shell_proc, v).await;
            env.push(assignment(shell_proc, key, value));
        }
        expanded_env.push(env);
        let mut redirs = Vec::new();
        for r in &cmd.redirects {
            let (word, expanded) = match r {
                Redirect::Write(_, w)
                | Redirect::Append(_, w)
                | Redirect::Read(_, w)
                | Redirect::ReadWrite(_, w)
                | Redirect::Clobber(_, w)
                | Redirect::DupWrite(_, w)
                | Redirect::DupRead(_, w) => {
                    (r.clone(), expand_word(os.clone(), shell_proc, w).await)
                }
                Redirect::HereDoc(..) => (r.clone(), String::new()),
            };
            redirs.push((word, expanded));
        }
        expanded_redirects.push(redirs);
    }
    give_stdin(shell_proc, held_stdin);

    // A command substitution can use up the deadline before dispatch and redirection.
    if let Some(msg) = shell_proc.check_limits() {
        if !shell_proc.deadline_stop {
            shell_proc.err_msg(msg);
        }
        shell_proc.deadline_stop = true;
        return (1, String::new());
    }

    // Abort if nounset error occurred during expansion
    if shell_proc.nounset_error {
        shell_proc.last_exit = 2;
        return (2, String::new());
    }

    // A command substitution can run past the deadline, so do not run the command it fed.
    if let Some(msg) = shell_proc.check_limits() {
        shell_proc.err_msg(msg);
        return (1, String::new());
    }

    // xtrace: print expanded commands to stderr
    if shell_proc.opt_xtrace {
        for i in 0..len {
            let mut parts: Vec<String> = Vec::new();
            for (k, v) in &expanded_env[i] {
                parts.push(format!("{k}={v}"));
            }
            parts.extend_from_slice(&expanded_args[i]);
            xtrace(shell_proc, &parts);
        }
    }

    // Bare assignment: no command, just VAR=value — apply to shell env
    if len == 1 && expanded_args[0].is_empty() {
        for (k, v) in &expanded_env[0] {
            shell_proc.set_env(k, v);
        }
        // With no command name, the status is that of the last command substitution.
        return (shell_proc.last_subst_status.unwrap_or(0), String::new());
    }

    // In a pipeline, a `command NAME` stage runs NAME as an ordinary stage that skips
    // functions, so it streams and is checked with the other stages.
    let mut skip_functions = vec![skip_function; len];
    if len > 1 {
        for (words, skip) in expanded_args.iter_mut().zip(&mut skip_functions) {
            while words.len() > 1 && words[0] == "command" && !words[1].starts_with('-') {
                words.remove(0);
                *skip = true;
            }
        }
    }
    // Other builtins `execute_pipeline_checked` runs, in a pipeline stage.
    let in_executor = |name: &str| len > 1 && runs_in_executor(name);

    // Resolve executables: for each stage, if the command is not a builtin,
    // function, or registered command, try to resolve it as an executable file.
    for i in 0..len {
        if expanded_args[i].is_empty() {
            continue;
        }
        let cmd = &expanded_args[i][0];
        if builtins::lookup(cmd).is_some()
            || in_executor(cmd)
            || (!skip_functions[i] && shell_proc.get_function(cmd).is_some())
            || commands::lookup(cmd).is_some()
            || command_fallback::serves(os.as_ref(), cmd)
        {
            continue;
        }
        if let Some((_path, target)) = resolve_executable(os.as_ref(), shell_proc, cmd).await {
            match target {
                ExecTarget::Multicall(name) => {
                    expanded_args[i][0] = name;
                }
                ExecTarget::Shebang(interp) => {
                    // Check if the interpreter resolves to a multicall binary
                    if let Some((_, ExecTarget::Multicall(mcname))) =
                        resolve_executable(os.as_ref(), shell_proc, &interp[0]).await
                    {
                        // Multicall: rewrite to <command> <script_path> [orig_args...]
                        let script_path = interp.last().unwrap().clone();
                        let orig_args = expanded_args[i][1..].to_vec();
                        let mut new_args = vec![mcname, script_path];
                        new_args.extend(orig_args);
                        expanded_args[i] = new_args;
                    } else {
                        let orig_args = expanded_args[i][1..].to_vec();
                        let mut new_args = interp;
                        new_args.extend(orig_args);
                        expanded_args[i] = new_args;
                    }
                }
            }
        }
    }

    // Ask the kernel about each command, before any stage starts.
    let mut requests: Vec<Option<CheckedCommand>> = Vec::with_capacity(len);
    for (i, (cmd, words)) in pipeline.iter().zip(&expanded_args).enumerate() {
        let Some((mut program, mut args)) = words.split_first() else {
            requests.push(None);
            continue;
        };
        // The commands inside the compound, or that `eval` or `.` runs, are checked when
        // they run.
        let function = !skip_functions[i] && shell_proc.get_function(program).is_some();
        if parser::is_compound_stage_call(cmd) || (in_executor(program) && !function) {
            requests.push(None);
            continue;
        }
        // `builtin NAME` runs the builtin NAME, so the kernel decides NAME.
        while program == "builtin"
            && let Some((inner, rest)) = args.split_first()
            && builtins::lookup(inner).is_some()
        {
            (program, args) = (inner, rest);
        }
        if !runs_in_shell(shell_proc, program, skip_functions[i]) {
            if os.command_fallback().is_some() {
                let request = CommandRequest::new(program, args, &shell_proc.cwd);
                if let Err(e) = os.check_fallback(&request).await {
                    shell_proc.err_msg(&format!("strands-shell: {program}: {e}"));
                    return (126, String::new());
                }
            }
            requests.push(None);
            continue;
        }
        let request = CommandRequest::new(program, args, &shell_proc.cwd);
        if let Err(e) = os.check_command(&request).await {
            shell_proc.err_msg(&format!("strands-shell: {program}: {e}"));
            return (126, String::new());
        }
        requests.push(Some(CheckedCommand {
            os: os.clone(),
            request: Some(request),
        }));
    }

    // Single command: check for builtins
    if len == 1 {
        if let Some(f) = builtins::lookup(&expanded_args[0][0]) {
            let name = expanded_args[0][0].clone();
            let args: Vec<String> = expanded_args[0][1..].to_vec();

            // `local` is left out, since it would save the temporary value as the one to
            // restore when the function returns.
            let prefix_env: &[(String, String)] = if !is_special(&name) && name != "local" {
                &expanded_env[0]
            } else {
                &[]
            };
            shell_proc.push_prefix_scope(prefix_env, false);

            let mut io_proc = shell_proc.fork();
            // Inherit stdin from shell_proc if present (e.g. CompoundPipeline). A stdin
            // redirect sets the caller's stdin aside until the builtin ends.
            shell_proc.transfer_fd(STDIN, &mut io_proc);
            let redirects_stdin = replaces_stdin(&expanded_redirects[0]);
            let mut kept_stdin = redirects_stdin.then(|| take_stdin(&mut io_proc)).flatten();
            let (out_tx, out_rx) = os::pipe(64);
            let (err_tx, err_rx) = os::pipe(64);
            // A writer the caller installed takes the place of the local pipe.
            if shell_proc.inherit_channel_writer(STDOUT, &mut io_proc) {
                drop(out_tx);
            } else {
                io_proc.set_channel_writer(STDOUT, out_tx);
            }
            let caller_stderr = shell_proc.inherit_channel_writer(STDERR, &mut io_proc);
            if !caller_stderr {
                io_proc.set_channel_writer(STDERR, err_tx.clone());
            }
            shell_proc.set_err_tx(err_tx);

            // Apply redirects to the io_proc so builtins see them
            if let Err(e) = apply_redirects(&os, &mut io_proc, &expanded_redirects[0]).await {
                shell_proc.clear_err_tx();
                if caller_stderr && let Some(tx) = shell_proc.stderr_channel() {
                    shell_proc.set_err_tx(tx);
                }
                // Messages from expanding a here-document come first.
                let pending = &io_proc.captured_stderr;
                shell_proc.write_stderr(&format!("{pending}strands-shell: {e}\n"));
                shell_proc.clear_err_tx();
                give_stdin(shell_proc, kept_stdin);
                shell_proc.pop_prefix_scope();
                return (1, String::new());
            }
            // Builtin diagnostics follow the command's own stderr redirection.
            if let Some(tx) = io_proc.stderr_channel() {
                shell_proc.set_err_tx(tx);
            }

            // Drain stdout/stderr concurrently with the builtin to avoid
            // deadlock when the builtin produces more output than the channel
            // capacity.
            let max_output = shell_proc.max_output;
            enum Drain {
                Capture(tokio::task::JoinHandle<String>),
                Copy(tokio::task::JoinHandle<()>),
            }
            let stdout_drain = if capture {
                Drain::Capture(tokio::task::spawn_local(async move {
                    let mut reader = FdReader::from_receiver(out_rx);
                    os::read_to_string_lossy_limited(&mut reader, max_output)
                        .await
                        .unwrap_or_default()
                }))
            } else {
                Drain::Copy(tokio::task::spawn_local(async move {
                    let mut reader = FdReader::from_receiver(out_rx);
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        let _ = tokio::io::copy(&mut reader, &mut tokio::io::stdout()).await;
                    }
                    #[cfg(target_arch = "wasm32")]
                    {
                        let mut buf = Vec::new();
                        let _ = reader.read_to_end(&mut buf).await;
                        let _ = std::io::Write::write_all(&mut std::io::stdout(), &buf);
                    }
                }))
            };
            let stderr_drain = if capture {
                Drain::Capture(tokio::task::spawn_local(async move {
                    let mut reader = FdReader::from_receiver(err_rx);
                    os::read_to_string_lossy_limited(&mut reader, max_output)
                        .await
                        .unwrap_or_default()
                }))
            } else {
                Drain::Copy(tokio::task::spawn_local(async move {
                    let mut reader = FdReader::from_receiver(err_rx);
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        let _ = tokio::io::copy(&mut reader, &mut tokio::io::stderr()).await;
                    }
                    #[cfg(target_arch = "wasm32")]
                    {
                        let mut buf = Vec::new();
                        let _ = reader.read_to_end(&mut buf).await;
                        let _ = std::io::Write::write_all(&mut std::io::stderr(), &buf);
                    }
                }))
            };
            for drain in [&stdout_drain, &stderr_drain] {
                match drain {
                    Drain::Capture(h) => tasks.own(h),
                    Drain::Copy(h) => tasks.own(h),
                }
            }

            let io_cell = RefCell::new(io_proc);
            let result = CURRENT_KERNEL
                .scope(
                    os.clone(),
                    CURRENT_PROCESS.scope(io_cell, async {
                        let r = f(os.as_ref(), shell_proc, &args).await;
                        // Transfer stdin back so it survives across loop iterations, or give
                        // back the caller's own when a redirect replaced it.
                        if redirects_stdin {
                            give_stdin(shell_proc, kept_stdin.take());
                        } else {
                            CURRENT_PROCESS.with(|p| p.borrow_mut().transfer_fd(STDIN, shell_proc));
                        }
                        r
                    }),
                )
                .await;
            shell_proc.pop_prefix_scope();
            if let Err(e) = &result {
                shell_proc.err_msg(&format!("strands-shell: {name}: {e}"));
            }
            shell_proc.clear_err_tx();

            let stdout_str = match stdout_drain {
                Drain::Capture(h) => h.await.unwrap_or_default(),
                Drain::Copy(h) => {
                    let _ = h.await;
                    String::new()
                }
            };
            let stderr_str = match stderr_drain {
                Drain::Capture(h) => h.await.unwrap_or_default(),
                Drain::Copy(h) => {
                    let _ = h.await;
                    String::new()
                }
            };
            if capture && !stderr_str.is_empty() {
                shell_proc.captured_stderr.push_str(&stderr_str);
            }

            let status = result.unwrap_or(1);
            let status = report_finished(os.as_ref(), shell_proc, requests[0].take(), status).await;
            return (status, stdout_str);
        }

        // Single command: check for functions
        if let Some(func_body) = shell_proc
            .get_function(&expanded_args[0][0])
            .filter(|_| !skip_function)
            .cloned()
        {
            shell_proc.push_prefix_scope(&expanded_env[0], true);
            let saved_args =
                std::mem::replace(&mut shell_proc.args, expanded_args[0][1..].to_vec());
            shell_proc.push_local_scope();
            shell_proc.depth += 1;
            let result = if expanded_redirects[0].is_empty() {
                Some(
                    Box::pin(execute_command_line_inner(
                        os.clone(),
                        shell_proc,
                        &func_body,
                    ))
                    .await,
                )
            } else {
                let body_os = os.clone();
                run_redirected(
                    os.clone(),
                    shell_proc,
                    &expanded_redirects[0],
                    move |proc| {
                        Box::pin(async move {
                            execute_command_line_inner(body_os, proc, &func_body).await
                        })
                    },
                )
                .await
            };
            // A failed redirect leaves the function's check unreported, so it is dropped.
            let started = result.is_some();
            let exit = match result.unwrap_or(Ok(1)) {
                Ok(code) => code,
                Err(ControlFlow::Return(code)) => code,
                Err(ControlFlow::Exit(code)) => {
                    if !std::mem::take(&mut shell_proc.refused_array) {
                        shell_proc.pending_exit = true;
                    }
                    code
                }
                Err(_) => shell_proc.last_exit,
            };
            shell_proc.depth -= 1;
            shell_proc.pop_local_scope();
            shell_proc.args = saved_args;
            shell_proc.pop_prefix_scope();
            let func_output = if capture {
                std::mem::take(&mut shell_proc.captured_output)
            } else {
                String::new()
            };
            let exit = if started {
                report_finished(os.as_ref(), shell_proc, requests[0].take(), exit).await
            } else {
                exit
            };
            return (exit, func_output);
        }
    }

    // Build a process for each stage
    let mut procs: Vec<Process> = (0..len).map(|_| shell_proc.fork()).collect();
    // Track each earlier stage's writes separately from the last stage.
    let early_host_writes: Vec<os::HostWrites> = procs[..len - 1]
        .iter_mut()
        .map(Process::isolate_host_writes)
        .collect();

    // Inherit stdin from shell_proc if present (used by CompoundPipeline). The first stage hands
    // back what it leaves unread when it ends, or a stdin redirect sets it aside.
    shell_proc.transfer_fd(STDIN, &mut procs[0]);
    let redirects_stdin = replaces_stdin(&expanded_redirects[0]);
    let kept_stdin = redirects_stdin.then(|| take_stdin(&mut procs[0])).flatten();
    let (stdin_back, mut stdin_returned) = tokio::sync::oneshot::channel();
    let mut stdin_back = (!redirects_stdin).then_some(stdin_back);

    // Apply per-command env prefixes, which the command sees exported. A plain set, so
    // `RANDOM=` reaches the command as a value rather than seeding the stage.
    for (i, env) in expanded_env.iter().enumerate() {
        for (k, v) in env {
            procs[i].set_plain_env(k, v);
            procs[i].set_exported(k, true);
        }
    }

    // Connect pipes between adjacent stages
    for i in 0..len - 1 {
        let (tx, rx) = os::pipe(64);
        procs[i].set_channel_writer(STDOUT, tx);
        procs[i + 1].set_channel_reader(STDIN, rx);
    }

    // Last stage stdout: the caller's writer, or a channel back to us
    let (last_tx, last_rx) = os::pipe(64);
    if shell_proc.inherit_channel_writer(STDOUT, &mut procs[len - 1]) {
        drop(last_tx);
    } else {
        procs[len - 1].set_channel_writer(STDOUT, last_tx);
    }

    // Every stage gets the caller's stderr writer, or a stderr channel back to us
    let mut stderr_rxs = Vec::with_capacity(len);
    for p in &mut procs {
        let (tx, rx) = os::pipe(64);
        if !shell_proc.inherit_channel_writer(STDERR, p) {
            p.set_channel_writer(STDERR, tx.clone());
        }
        p.set_err_tx(tx);
        stderr_rxs.push(rx);
    }

    // Apply redirections to each stage
    for (i, redirs) in expanded_redirects.iter().enumerate() {
        if let Err(e) = apply_redirects(&os, &mut procs[i], redirs).await {
            while let Ok(text) = stderr_rxs[i].try_recv() {
                shell_proc.write_stderr(&String::from_utf8_lossy(&text));
            }
            shell_proc.err_msg(&format!("strands-shell: {e}"));
            if redirects_stdin {
                give_stdin(shell_proc, kept_stdin);
            } else {
                procs[0].transfer_fd(STDIN, shell_proc);
            }
            return (1, String::new());
        }
        if let Some(tx) = procs[i].stderr_channel() {
            procs[i].set_err_tx(tx);
        }
    }

    // Spawn each stage as a tokio task with CURRENT_PROCESS set
    // Use spawn_local so builtins (non-Send futures) can run in pipeline stages
    let mut handles = Vec::with_capacity(len);
    for (i, child) in procs.into_iter().enumerate() {
        let back = if i == 0 { stdin_back.take() } else { None };
        if expanded_args[i].is_empty() {
            if let Some(back) = back {
                let mut child = child;
                let _ = back.send(take_stdin(&mut child));
            }
            continue;
        }
        let name = expanded_args[i][0].clone();
        let args: Vec<String> = expanded_args[i][1..].to_vec();
        let os = os.clone();

        // Check for builtin, function, or script before spawning
        let builtin = builtins::lookup(&name);
        let func_body = child
            .get_function(&name)
            .filter(|_| !skip_functions[i])
            .cloned();
        let is_script = name == "lash" || name == "sh";
        // Unless a function has the name, `eval`, `.`, and the like run as a one-command
        // body in the stage's subshell, with the words already expanded.
        let is_function = func_body.is_some();
        let func_body = if !is_function && in_executor(&name) {
            let args = expanded_args[i]
                .iter()
                .map(|word| vec![parser::WordPart::SingleQuoted(word.clone())])
                .collect();
            let command = parser::Command {
                env: Vec::new(),
                args,
                redirects: Vec::new(),
            };
            Some(vec![(parser::Item::Pipeline(vec![command], false), None)])
        } else {
            func_body
        };

        if builtin.is_some() || func_body.is_some() || is_script {
            // Builtins/functions: child has pipe fds (for I/O via CURRENT_PROCESS),
            // state_proc is a fork with env/functions but no fds (for builtin &mut Process)
            let mut state_proc = child.fork();
            if is_script {
                // The child shell's argv[0], used as `$0` by `sh -c`.
                state_proc.arg0 = name.clone();
                // A child shell starts with only the exported variables.
                state_proc.keep_exported_only();
                // A child shell starts with default options, not the parent's `set` flags,
                // and a tested context around `sh` doesn't reach the child's own `set -e`.
                state_proc.opt_errexit = false;
                state_proc.opt_nounset = false;
                state_proc.opt_xtrace = false;
                state_proc.opt_pipefail = false;
                state_proc.errexit_ignored = 0;
            }
            let handle = tokio::task::spawn_local(CURRENT_KERNEL.scope(
                os.clone(),
                run_stage(back, child, async move {
                    if is_script {
                        // Hand the stage's stdin to the script's commands.
                        CURRENT_PROCESS
                            .with(|p| p.borrow_mut().transfer_fd(STDIN, &mut state_proc));
                        if args.is_empty() {
                            return 0;
                        }
                        // Capture both streams, so each reaches this stage's redirected fd.
                        state_proc.capture = true;
                        state_proc.clear_err_tx();
                        let exit = run_script(os, &mut state_proc, &args[0], &args[1..]).await;
                        CURRENT_PROCESS
                            .with(|p| state_proc.transfer_fd(STDIN, &mut p.borrow_mut()));
                        let output = std::mem::take(&mut state_proc.captured_output);
                        if !output.is_empty()
                            && let Ok(mut w) = crate::io::stdout()
                        {
                            let _ = w.write_all(output.as_bytes()).await;
                        }
                        let errors = std::mem::take(&mut state_proc.captured_stderr);
                        if !errors.is_empty()
                            && let Ok(mut w) = crate::io::stderr()
                        {
                            let _ = w.write_all(errors.as_bytes()).await;
                        }
                        return exit;
                    }
                    if let Some(f) = builtin {
                        return match f(os.as_ref(), &mut state_proc, &args).await {
                            Ok(code) => code,
                            // A reader that went away stops the writer quietly, as SIGPIPE does.
                            Err(e)
                                if e.downcast_ref::<std::io::Error>().is_some_and(|io| {
                                    io.kind() == std::io::ErrorKind::BrokenPipe
                                }) =>
                            {
                                1
                            }
                            Err(e) => {
                                if let Ok(mut w) = crate::io::stderr() {
                                    let _ = w
                                        .write_all(
                                            format!("strands-shell: {name}: {e}\n").as_bytes(),
                                        )
                                        .await;
                                }
                                1
                            }
                        };
                    }
                    if let Some(body) = func_body {
                        if is_function {
                            state_proc.args = args;
                            state_proc.push_local_scope();
                            state_proc.depth += 1;
                        }
                        state_proc.capture = true;
                        // Transfer stdin from child (CURRENT_PROCESS) so the
                        // function body's commands can read pipeline input.
                        CURRENT_PROCESS.with(|p| {
                            p.borrow_mut().transfer_fd(STDIN, &mut state_proc);
                        });
                        let exit = match Box::pin(execute_command_line_inner(
                            os.clone(),
                            &mut state_proc,
                            &body,
                        ))
                        .await
                        {
                            Ok(code) => code,
                            Err(ControlFlow::Return(code)) => code,
                            Err(ControlFlow::Exit(code)) => code,
                            Err(_) => state_proc.last_exit,
                        };
                        if is_function {
                            state_proc.pop_local_scope();
                        }
                        CURRENT_PROCESS.with(|p| {
                            state_proc.transfer_fd(STDIN, &mut p.borrow_mut());
                        });
                        // Write captured output to the pipeline's stdout
                        let output = std::mem::take(&mut state_proc.captured_output);
                        if !output.is_empty()
                            && let Ok(mut w) = crate::io::stdout()
                        {
                            let _ = w.write_all(output.as_bytes()).await;
                        }
                        let errors = std::mem::take(&mut state_proc.captured_stderr);
                        if !errors.is_empty()
                            && let Ok(mut w) = crate::io::stderr()
                        {
                            let _ = w.write_all(errors.as_bytes()).await;
                        }
                        return exit;
                    }
                    unreachable!()
                }),
            ));
            tasks.own(&handle);
            handles.push((i, handle));
        } else {
            // External commands see only the exported variables.
            let mut child = child;
            child.keep_exported_only();
            let handle = tokio::task::spawn_local(CURRENT_KERNEL.scope(
                os.clone(),
                run_stage(back, child, async move {
                    match commands::lookup(&name) {
                        Some(f) => match f(os.as_ref(), &args).await {
                            Ok(code) => code,
                            Err(e) => {
                                if let Ok(mut w) = crate::io::stderr() {
                                    let _ = w
                                        .write_all(
                                            format!("strands-shell: {name}: {e}\n").as_bytes(),
                                        )
                                        .await;
                                }
                                1
                            }
                        },
                        None => {
                            if let Some(fallback) = os.command_fallback() {
                                let context = CURRENT_PROCESS.with(|p| {
                                    command_fallback::CommandContext::new(
                                        &mut p.borrow_mut(),
                                        name,
                                        args,
                                    )
                                });
                                return command_fallback::run(fallback, context).await;
                            }
                            if let Ok(mut w) = crate::io::stderr() {
                                let _ = w
                                    .write_all(
                                        format!("strands-shell: {name}: command not found\n")
                                            .as_bytes(),
                                    )
                                    .await;
                            }
                            127
                        }
                    }
                }),
            ));
            tasks.own(&handle);
            handles.push((i, handle));
        }
    }

    // Drain last stage stdout
    let max_output = shell_proc.max_output;
    let stdout_drain = if capture {
        let handle = tokio::spawn(async move {
            let mut reader = FdReader::from_receiver(last_rx);
            os::read_to_string_lossy_limited(&mut reader, max_output)
                .await
                .unwrap_or_default()
        });
        tasks.own(&handle);
        Some(handle)
    } else {
        let handle = tokio::spawn(async move {
            let mut reader = FdReader::from_receiver(last_rx);
            #[cfg(not(target_arch = "wasm32"))]
            {
                let mut stdout = tokio::io::stdout();
                let _ = tokio::io::copy(&mut reader, &mut stdout).await;
            }
            #[cfg(target_arch = "wasm32")]
            {
                let mut buf = Vec::new();
                let _ = reader.read_to_end(&mut buf).await;
                let _ = std::io::Write::write_all(&mut std::io::stdout(), &buf);
            }
            String::new()
        });
        tasks.own(&handle);
        Some(handle)
    };

    // Drain stderr in stage order, or one task per stage with a fallback.
    let stderr_groups = if tasks.concurrent_stderr() {
        stderr_rxs.into_iter().map(|rx| vec![rx]).collect()
    } else {
        vec![stderr_rxs]
    };
    let mut stderr_drains = Vec::with_capacity(len);
    for group in stderr_groups {
        let handle = tokio::spawn(async move {
            let mut all = String::new();
            for rx in group {
                let mut reader = FdReader::from_receiver(rx);
                if capture {
                    all.push_str(
                        &os::read_to_string_lossy_limited(&mut reader, max_output)
                            .await
                            .unwrap_or_default(),
                    );
                    continue;
                }
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let mut stderr = tokio::io::stderr();
                    let _ = tokio::io::copy(&mut reader, &mut stderr).await;
                }
                #[cfg(target_arch = "wasm32")]
                {
                    let mut buf = Vec::new();
                    let _ = reader.read_to_end(&mut buf).await;
                    let _ = std::io::Write::write_all(&mut std::io::stderr(), &buf);
                }
            }
            all
        });
        tasks.own(&handle);
        stderr_drains.push(handle);
    }

    // Wait for all command tasks.
    let mut stage_exits = vec![0; len];
    for (stage, handle) in handles {
        if let Ok(exit) = handle.await {
            stage_exits[stage] =
                report_finished(os.as_ref(), shell_proc, requests[stage].take(), exit).await;
        }
    }
    if redirects_stdin {
        give_stdin(shell_proc, kept_stdin);
    } else if let Ok(unread) = stdin_returned.try_recv() {
        give_stdin(shell_proc, unread);
    }

    let stdout_str = if let Some(h) = stdout_drain {
        h.await.unwrap_or_default()
    } else {
        String::new()
    };
    let mut stderr_str = String::new();
    for handle in stderr_drains {
        stderr_str.push_str(&handle.await.unwrap_or_default());
    }
    if capture && !stderr_str.is_empty() {
        shell_proc.captured_stderr.push_str(&stderr_str);
    }
    for (stage, writes) in early_host_writes.into_iter().enumerate() {
        let failures = writes.settle().await;
        for failure in &failures {
            shell_proc.err_msg(&format!("strands-shell: {failure}"));
        }
        if stage_exits[stage] == 0 && !failures.is_empty() {
            stage_exits[stage] = 1;
        }
    }
    stage_exits[len - 1] = settle_host_writes(shell_proc, stage_exits[len - 1]).await;
    let last_exit = if shell_proc.opt_pipefail {
        stage_exits
            .into_iter()
            .rev()
            .find(|&exit| exit != 0)
            .unwrap_or(0)
    } else {
        stage_exits[len - 1]
    };

    (last_exit, stdout_str)
}
