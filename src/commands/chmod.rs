use crate::prelude::*;

const HELP: &str = "Usage: chmod MODE FILE...
Change file mode bits.

MODE is an octal number (e.g. 755) or symbolic (e.g. +x, -w, u+rw, go-w).";

fn parse_symbolic_mode(
    mode_str: &str,
    current: u32,
    umask: u32,
) -> Result<u32, Box<dyn std::error::Error + Send + Sync>> {
    let mut result = current & 0o7777;
    for clause in mode_str.split(',') {
        let mut chars = clause.chars().peekable();
        // Parse who: u, g, o, a
        let mut who: u32 = 0;
        while let Some(&c) = chars.peek() {
            match c {
                'u' => {
                    who |= 0o700;
                    chars.next();
                }
                'g' => {
                    who |= 0o070;
                    chars.next();
                }
                'o' => {
                    who |= 0o007;
                    chars.next();
                }
                'a' => {
                    who |= 0o777;
                    chars.next();
                }
                _ => break,
            }
        }
        // With no `u`, `g`, `o` or `a`, the mode is for all, less what the umask holds back
        let held_back = if who == 0 { umask } else { 0 };
        if who == 0 {
            who = 0o777;
        }
        // Parse op: +, -, =
        let op = chars.next().ok_or("chmod: invalid mode")?;
        if !matches!(op, '+' | '-' | '=') {
            return Err(format!("chmod: invalid operator '{}'", op).into());
        }
        // Parse perms: r, w, x
        let mut perms: u32 = 0;
        for c in chars {
            match c {
                'r' => perms |= 0o444,
                'w' => perms |= 0o222,
                'x' => perms |= 0o111,
                _ => return Err(format!("chmod: invalid permission '{}'", c).into()),
            }
        }
        let bits = perms & who & !held_back;
        match op {
            '+' => result |= bits,
            '-' => result &= !bits,
            '=' => result = (result & !who) | bits,
            _ => unreachable!(),
        }
    }
    Ok(result)
}

#[command("chmod")]
async fn cmd_chmod(os: &dyn Kernel, args: &[String]) -> CommandResult {
    let mut parser = lexopt::Parser::from_args(args);
    let mut mode_str = None;
    let mut is_minus_mode = false;
    let mut files = Vec::new();
    loop {
        // `-x` is a mode, not an option
        let minus_mode = parser.try_raw_args().and_then(|mut rest| {
            rest.next_if(|arg| {
                let arg = arg.to_string_lossy();
                mode_str.is_none() && arg.starts_with('-') && arg[1..].starts_with(['r', 'w', 'x'])
            })
        });
        if let Some(mode) = minus_mode {
            mode_str = Some(mode.string()?);
            is_minus_mode = true;
            continue;
        }
        let Some(arg) = parser.next()? else { break };
        match arg {
            Long("help") => {
                let mut w = io::stdout()?;
                wprintln!(w, "{}", HELP)?;
                return Ok(0);
            }
            Value(val) => {
                let s = val.string()?;
                if mode_str.is_none() {
                    mode_str = Some(s);
                } else {
                    files.push(s);
                }
            }
            _ => return Err(arg.unexpected().into()),
        }
    }
    let mode_str = mode_str.ok_or("chmod: missing operand")?;
    if files.is_empty() {
        return Err("chmod: missing file operand".into());
    }

    let umask = io::with_process(|p| p.umask);
    let mut ew = None;
    for path in &files {
        let mode = if mode_str.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            u32::from_str_radix(&mode_str, 8)?
        } else {
            let st = io::stat(os, path).await;
            let mode = parse_symbolic_mode(&mode_str, st.mode, umask)?;
            let asked = parse_symbolic_mode(&mode_str, st.mode, 0)?;
            // As GNU does: `-w` that leaves the file writable by others is not a success
            if is_minus_mode && mode & !asked != 0 {
                if ew.is_none() {
                    ew = Some(io::stderr()?);
                }
                let ew = ew.as_mut().expect("stderr was just taken");
                wprintln!(
                    ew,
                    "strands-shell: chmod: {path}: new permissions are {mode:o}, not {asked:o}"
                )?;
            }
            mode
        };
        if let Err(e) = io::set_permissions(os, path, mode).await {
            if ew.is_none() {
                ew = Some(io::stderr()?);
            }
            let ew = ew.as_mut().expect("stderr was just taken");
            wprintln!(ew, "strands-shell: chmod: {}", e)?;
        }
    }
    Ok(i32::from(ew.is_some()))
}
