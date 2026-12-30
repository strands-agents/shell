use std::future::Future;
use std::pin::Pin;

use crate::commands::CommandResult;
use crate::exec::MAX_EXPRESSION_NESTING;
use crate::os::{ACCESS_R, ACCESS_W, ACCESS_X, Kernel, Process};

pub fn builtin_test<'a>(
    os: &'a dyn Kernel,
    proc: &'a mut Process,
    args: &'a [String],
) -> Pin<Box<dyn Future<Output = CommandResult> + 'a>> {
    run_test(os, proc, args, "test")
}

/// `[` is `test` with a required closing `]`. Under the name `test`, `]` is
/// an ordinary word.
pub fn builtin_bracket<'a>(
    os: &'a dyn Kernel,
    proc: &'a mut Process,
    args: &'a [String],
) -> Pin<Box<dyn Future<Output = CommandResult> + 'a>> {
    run_test(os, proc, args, "[")
}

fn run_test<'a>(
    os: &'a dyn Kernel,
    proc: &'a mut Process,
    args: &'a [String],
    name: &'static str,
) -> Pin<Box<dyn Future<Output = CommandResult> + 'a>> {
    Box::pin(async move {
        let args = match args.split_last() {
            _ if name == "test" => args,
            Some((last, rest)) if last == "]" => rest,
            _ => {
                proc.err_msg("strands-shell: [: missing `]'");
                return Ok(2);
            }
        };
        match eval(args, os, proc).await {
            Ok(result) => Ok(if result == Some(true) { 0 } else { 1 }),
            Err(message) => {
                proc.err_msg(&format!("strands-shell: {name}: {message}"));
                Ok(2)
            }
        }
    })
}

/// A test's truth value, or the usage error that makes it exit 2.
type Eval = Result<bool, String>;

/// Evaluate by POSIX's argument-count rules, so `( -n -eq )` reads `-eq` as
/// the operand of `-n` and `( -eq )` as a comparison, as bash does. With
/// three arguments a binary operator in the middle wins, even when the left
/// operand is `!` or `(`. Longer expressions go to the parser. `None` is an
/// expression that isn't well formed but stays a quiet false, so `!` can't
/// turn it true.
fn eval<'a>(
    args: &'a [String],
    os: &'a dyn Kernel,
    proc: &'a Process,
) -> Pin<Box<dyn Future<Output = Result<Option<bool>, String>> + 'a>> {
    Box::pin(async move {
        // Also checked after `!` or `(` peel words off, as in `! ! ( !`.
        if let Some(operand) = missing_unary_operator(args) {
            return Err(format!("{operand}: unary operator expected"));
        }
        let result = match args {
            [] => Ok(false),
            [arg] => Ok(!arg.is_empty()),
            [bang, arg] if bang == "!" => Ok(arg.is_empty()),
            [op, arg] if is_unary_op(op) => Ok(eval_unary(op, arg, os, proc).await),
            [left, op, right] if is_binary_op(op) => binary(left, op, right, os, proc).await,
            [left, op, right] if matches!(op.as_str(), "-a" | "-o") => {
                let (left, right) = (!left.is_empty(), !right.is_empty());
                Ok(if op == "-a" {
                    left && right
                } else {
                    left || right
                })
            }
            [open, arg, close] if open == "(" && close == ")" => Ok(!arg.is_empty()),
            [bang, rest @ ..] if bang == "!" && matches!(rest.len(), 2 | 3) => {
                return Ok(eval(rest, os, proc).await?.map(|r| !r));
            }
            [open, rest @ .., close] if open == "(" && close == ")" && rest.len() == 2 => {
                return eval(rest, os, proc).await;
            }
            // Any other form of three or fewer is malformed: an error when
            // the parser leaves words over, otherwise a quiet false.
            _ if args.len() <= 3 => {
                parse_whole(args, os, proc).await?;
                return Ok(None);
            }
            _ => return parse_whole(args, os, proc).await,
        };
        result.map(Some)
    })
}

/// Run the parser over all of `args`. Words left over, such as a binary
/// operator with no right operand, are an error. The parser also stops after
/// an operator it does not implement, which stays a quiet false (`None`).
async fn parse_whole(
    args: &[String],
    os: &dyn Kernel,
    proc: &Process,
) -> Result<Option<bool>, String> {
    let mut pos = 0;
    let result = parse_or(args, &mut pos, 0, os, proc).await?;
    if pos == args.len() {
        Ok(Some(result))
    } else if is_unsupported_unary_op(&args[pos - 1]) {
        Ok(None)
    } else {
        Err("too many arguments".to_string())
    }
}

/// A binary test; an integer operator rejects an operand that isn't one.
async fn binary(left: &str, op: &str, right: &str, os: &dyn Kernel, proc: &Process) -> Eval {
    if matches!(op, "-eq" | "-ne" | "-lt" | "-le" | "-gt" | "-ge")
        && let Some(bad) = [left, right].into_iter().find(|s| integer(s).is_none())
    {
        return Err(format!("{bad}: integer expression expected"));
    }
    Ok(eval_binary(left, op, right, os, proc).await)
}

/// Bash reads two arguments as a unary operator and its operand, so a first
/// word that is not one, as in `[ x = ]`, is a usage error. Returns that word.
/// Also covers the same pair after a leading `!`.
fn missing_unary_operator(args: &[String]) -> Option<&str> {
    match args {
        [bang, first, _] if bang == "!" && !is_binary_op(first) => {
            missing_unary_operator(&args[1..])
        }
        [first, _] if first != "!" && !is_unary_op(first) && !is_unsupported_unary_op(first) => {
            Some(first.as_str())
        }
        _ => None,
    }
}

/// Unary operators bash knows but this shell does not implement.
fn is_unsupported_unary_op(s: &str) -> bool {
    matches!(s, "-v" | "-R" | "-N" | "-o")
}

/// `depth` is how many `(` are open around this part of the expression.
fn parse_or<'a>(
    args: &'a [String],
    pos: &'a mut usize,
    depth: usize,
    os: &'a dyn Kernel,
    proc: &'a Process,
) -> Pin<Box<dyn Future<Output = Eval> + 'a>> {
    Box::pin(async move {
        let mut result = parse_and(args, pos, depth, os, proc).await?;
        while *pos < args.len() && args[*pos] == "-o" {
            *pos += 1;
            let rhs = parse_and(args, pos, depth, os, proc).await?;
            result = result || rhs;
        }
        Ok(result)
    })
}

fn parse_and<'a>(
    args: &'a [String],
    pos: &'a mut usize,
    depth: usize,
    os: &'a dyn Kernel,
    proc: &'a Process,
) -> Pin<Box<dyn Future<Output = Eval> + 'a>> {
    Box::pin(async move {
        let mut result = parse_not(args, pos, depth, os, proc).await?;
        while *pos < args.len() && args[*pos] == "-a" {
            *pos += 1;
            let rhs = parse_not(args, pos, depth, os, proc).await?;
            result = result && rhs;
        }
        Ok(result)
    })
}

async fn parse_not<'a>(
    args: &'a [String],
    pos: &mut usize,
    depth: usize,
    os: &'a dyn Kernel,
    proc: &'a Process,
) -> Eval {
    if *pos < args.len() && args[*pos] == "!" {
        *pos += 1;
        Ok(!parse_primary(args, pos, depth, os, proc).await?)
    } else {
        parse_primary(args, pos, depth, os, proc).await
    }
}

async fn parse_primary<'a>(
    args: &'a [String],
    pos: &mut usize,
    depth: usize,
    os: &'a dyn Kernel,
    proc: &'a Process,
) -> Eval {
    if *pos >= args.len() {
        return Ok(false);
    }

    if args[*pos] == "(" {
        if depth == MAX_EXPRESSION_NESTING {
            return Err("too many parentheses".to_string());
        }
        *pos += 1;
        let result = parse_or(args, pos, depth + 1, os, proc).await?;
        if *pos < args.len() && args[*pos] == ")" {
            *pos += 1;
        }
        return Ok(result);
    }

    if *pos + 2 < args.len()
        && let Some(next) = args.get(*pos + 1)
        && is_binary_op(next)
    {
        let left = &args[*pos];
        let op = &args[*pos + 1];
        let right = &args[*pos + 2];
        *pos += 3;
        return binary(left, op, right, os, proc).await;
    }

    if *pos + 1 < args.len() && is_unary_op(&args[*pos]) {
        let op = &args[*pos];
        let arg = &args[*pos + 1];
        *pos += 2;
        return Ok(eval_unary(op, arg, os, proc).await);
    }

    let s = &args[*pos];
    *pos += 1;
    Ok(!s.is_empty())
}

pub(crate) fn is_unary_op(s: &str) -> bool {
    matches!(
        s,
        "-n" | "-z"
            | "-e"
            | "-f"
            | "-d"
            | "-r"
            | "-w"
            | "-x"
            | "-s"
            | "-L"
            | "-h"
            | "-a"
            | "-b"
            | "-c"
            | "-p"
            | "-u"
            | "-g"
            | "-k"
            | "-t"
            | "-O"
            | "-G"
            | "-S"
    )
}

pub(crate) fn is_binary_op(s: &str) -> bool {
    matches!(
        s,
        "=" | "=="
            | "!="
            | "-eq"
            | "-ne"
            | "-lt"
            | "-le"
            | "-gt"
            | "-ge"
            | "<"
            | ">"
            | "-nt"
            | "-ot"
            | "-ef"
    )
}

pub(crate) async fn eval_unary(op: &str, arg: &str, os: &dyn Kernel, proc: &Process) -> bool {
    // An empty path names no file.
    if arg.is_empty() && !matches!(op, "-n" | "-z" | "-t") {
        return false;
    }
    match op {
        "-n" => !arg.is_empty(),
        "-z" => arg.is_empty(),
        "-e" | "-a" => os.stat(proc, arg).await.exists,
        "-f" => os.stat(proc, arg).await.is_file,
        "-d" => os.stat(proc, arg).await.is_dir,
        "-s" => os.stat(proc, arg).await.len > 0,
        "-L" | "-h" => os.lstat(proc, arg).await.is_symlink,
        "-S" => os.stat(proc, arg).await.is_socket,
        "-p" => os.stat(proc, arg).await.is_fifo,
        "-b" => os.stat(proc, arg).await.is_block_device,
        "-c" => os.stat(proc, arg).await.is_char_device,
        "-r" => os.access(proc, arg, ACCESS_R).await,
        "-w" => os.access(proc, arg, ACCESS_W).await,
        "-x" => os.access(proc, arg, ACCESS_X).await,
        "-u" => os.stat(proc, arg).await.mode & 0o4000 != 0,
        "-g" => os.stat(proc, arg).await.mode & 0o2000 != 0,
        "-k" => os.stat(proc, arg).await.mode & 0o1000 != 0,
        "-t" => {
            let fd: i32 = arg.parse().unwrap_or(-1);
            os.isatty(fd)
        }
        "-O" => os.access(proc, arg, ACCESS_R).await,
        "-G" => os.access(proc, arg, ACCESS_R).await,
        _ => false,
    }
}

pub(crate) async fn eval_binary(
    left: &str,
    op: &str,
    right: &str,
    os: &dyn Kernel,
    proc: &Process,
) -> bool {
    if matches!(op, "-nt" | "-ot" | "-ef") && (left.is_empty() || right.is_empty()) {
        return op == "-nt" && !left.is_empty() && os.stat(proc, left).await.exists
            || op == "-ot" && !right.is_empty() && os.stat(proc, right).await.exists;
    }
    match op {
        "=" | "==" => left == right,
        "!=" => left != right,
        "<" => left < right,
        ">" => left > right,
        "-eq" => num(left) == num(right),
        "-ne" => num(left) != num(right),
        "-lt" => num(left) < num(right),
        "-le" => num(left) <= num(right),
        "-gt" => num(left) > num(right),
        "-ge" => num(left) >= num(right),
        "-nt" => {
            let a = os.stat(proc, left).await.modified;
            let b = os.stat(proc, right).await.modified;
            matches!((a, b), (Some(a), Some(b)) if a > b)
        }
        "-ot" => {
            let a = os.stat(proc, left).await.modified;
            let b = os.stat(proc, right).await.modified;
            matches!((a, b), (Some(a), Some(b)) if a < b)
        }
        "-ef" => {
            let a = os.stat(proc, left).await;
            let b = os.stat(proc, right).await;
            a.exists && b.exists && a.dev == b.dev && a.ino == b.ino
        }
        _ => false,
    }
}

fn num(s: &str) -> i64 {
    integer(s).unwrap_or(0)
}

/// Read an integer operand as bash does: decimal with an optional sign, any
/// whitespace before it and blanks after it.
fn integer(s: &str) -> Option<i64> {
    s.trim_start_matches([' ', '\t', '\n', '\x0b', '\x0c', '\r'])
        .trim_end_matches([' ', '\t'])
        .parse()
        .ok()
}
