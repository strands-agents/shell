use crate::prelude::*;

const HELP: &str = "Usage: wc [-lwc] [FILE]...
Print newline, word, and byte counts.

Options:
  -l    print line count
  -w    print word count
  -c    print byte count";

#[derive(Default)]
struct Counts {
    lines: usize,
    words: usize,
    bytes: usize,
}

async fn count_stream<R: tokio::io::AsyncRead + Unpin>(r: &mut R) -> std::io::Result<Counts> {
    let mut c = Counts::default();
    let mut buf = [0u8; 8192];
    let mut in_word = false;
    loop {
        let n = r.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        c.bytes += n;
        for &b in &buf[..n] {
            if b == b'\n' {
                c.lines += 1;
            }
            if b == b' ' || b == b'\t' || b == b'\n' || b == b'\r' {
                in_word = false;
            } else if !in_word {
                in_word = true;
                c.words += 1;
            }
        }
    }
    Ok(c)
}

async fn print_counts(
    w: &mut crate::os::FdWriter,
    c: &Counts,
    show: [bool; 3],
    width: usize,
    name: &str,
) -> std::io::Result<()> {
    for (value, shown) in [c.lines, c.words, c.bytes].into_iter().zip(show) {
        if shown {
            wprint!(w, "{value:>width$}")?;
        }
    }
    wprintln!(w, "{name}")
}

#[command("wc")]
async fn cmd_wc(os: &dyn Kernel, args: &[String]) -> CommandResult {
    let mut parser = lexopt::Parser::from_args(args);
    let mut opt_l = false;
    let mut opt_w = false;
    let mut opt_c = false;
    let mut files = Vec::new();
    while let Some(arg) = parser.next()? {
        match arg {
            Short('l') => opt_l = true,
            Short('w') => opt_w = true,
            Short('c') => opt_c = true,
            Short('h') | Long("help") => {
                let mut w = io::stdout()?;
                wprintln!(w, "{}", HELP)?;
                return Ok(0);
            }
            Value(val) => files.push(val.string()?),
            _ => return Err(arg.unexpected().into()),
        }
    }
    if !opt_l && !opt_w && !opt_c {
        opt_l = true;
        opt_w = true;
        opt_c = true;
    }

    // GNU wc doesn't pad a single count of a single input.
    let show = [opt_l, opt_w, opt_c];
    let width = if files.len() <= 1 && show.iter().filter(|&&o| o).count() == 1 {
        1
    } else {
        7
    };
    let mut w = io::stdout()?;
    let mut total = Counts::default();

    if files.is_empty() {
        let mut r = io::stdin()?;
        let c = count_stream(&mut r).await?;
        print_counts(&mut w, &c, show, width, "").await?;
        return Ok(0);
    }

    let mut ew = None;
    for path in &files {
        let c = match io::open(os, path, OpenFlags::read()).await {
            Ok(fd) => count_stream(&mut io::take_reader(fd)?).await,
            Err(e) => Err(e),
        };
        let c = match c {
            Ok(c) => c,
            Err(e) => {
                if ew.is_none() {
                    ew = Some(io::stderr()?);
                }
                let ew = ew.as_mut().expect("stderr was just taken");
                wprintln!(ew, "strands-shell: wc: {}", e)?;
                continue;
            }
        };
        total.lines += c.lines;
        total.words += c.words;
        total.bytes += c.bytes;
        print_counts(&mut w, &c, show, width, &format!(" {path}")).await?;
    }
    if files.len() > 1 {
        print_counts(&mut w, &total, show, width, " total").await?;
    }
    Ok(i32::from(ew.is_some()))
}
