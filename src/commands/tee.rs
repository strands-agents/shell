use crate::prelude::*;

const HELP: &str = "Usage: tee [-a] [FILE]...
Copy stdin to stdout and each FILE.

Options:
  -a    append to files instead of overwriting";

#[command("tee")]
async fn cmd_tee(os: &dyn Kernel, args: &[String]) -> CommandResult {
    let mut parser = lexopt::Parser::from_args(args);
    let mut append = false;
    let mut files = Vec::new();
    while let Some(arg) = parser.next()? {
        match arg {
            Short('a') => append = true,
            Short('h') | Long("help") => {
                let mut w = io::stdout()?;
                wprintln!(w, "{}", HELP)?;
                return Ok(0);
            }
            Value(val) => files.push(val.string()?),
            _ => return Err(arg.unexpected().into()),
        }
    }
    let flags = if append {
        OpenFlags::append()
    } else {
        OpenFlags::write()
    };
    let mut writers = Vec::new();
    let mut ew = None;
    for path in &files {
        match io::open(os, path, flags).await {
            Ok(fd) => writers.push(io::take_writer(fd)?),
            Err(e) => {
                if ew.is_none() {
                    ew = Some(io::stderr()?);
                }
                let ew = ew.as_mut().expect("stderr was just taken");
                wprintln!(ew, "strands-shell: tee: {}", e)?;
            }
        }
    }
    let mut r = io::stdin()?;
    let mut stdout = io::stdout()?;
    let mut buf = [0u8; 8192];
    loop {
        let n = r.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        stdout.write_all(&buf[..n]).await?;
        for w in &mut writers {
            w.write_all(&buf[..n]).await?;
        }
    }
    Ok(i32::from(ew.is_some()))
}
