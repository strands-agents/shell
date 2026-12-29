use crate::prelude::*;

const HELP: &str = "Usage: sort [OPTIONS] [FILE]...
Sort lines of text.

Options:
  -r    reverse the result of comparisons
  -n    compare according to string numerical value
  -h    compare human readable numbers (e.g., 2K 1G)
  -k FIELD  sort by field number (1-based), e.g. -k2,2n
  -t SEP    use SEP as field separator
  -s    stabilize sort by disabling last-resort comparison
  -u    output only unique lines
  -f    fold lower case to upper case for comparison
  -b    ignore leading blanks in sort keys";

async fn read_lines(
    os: &dyn Kernel,
    files: &[String],
) -> Result<Vec<String>, Box<dyn std::error::Error + Send + Sync>> {
    let mut lines = Vec::new();
    if files.is_empty() {
        append_lines(io::stdin()?, &mut lines).await?;
    }
    for path in files {
        let fd = io::open(os, path, OpenFlags::read()).await?;
        append_lines(io::take_reader(fd)?, &mut lines).await?;
    }
    Ok(lines)
}

async fn append_lines(reader: crate::os::FdReader, lines: &mut Vec<String>) -> std::io::Result<()> {
    let mut reader = BufReader::new(reader);
    let mut line = String::new();
    while reader.read_line(&mut line).await? != 0 {
        lines.push(line.strip_suffix('\n').unwrap_or(&line).to_string());
        line.clear();
    }
    Ok(())
}

#[derive(Default)]
struct KeySpec {
    start_field: usize,
    end_field: Option<usize>,
    numeric: bool,
    human: bool,
    reverse: bool,
    fold_case: bool,
    ignore_blanks: bool,
}

fn parse_key_spec(s: &str) -> Result<KeySpec, Box<dyn std::error::Error + Send + Sync>> {
    let mut ks = KeySpec::default();
    let (start, end) = s.split_once(',').unwrap_or((s, ""));
    let start_field = start.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    ks.start_field = start_field.parse::<usize>()?;
    let end_field = end.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    if !end_field.is_empty() {
        ks.end_field = Some(end_field.parse::<usize>()?);
    }
    let flags = [&start[start_field.len()..], &end[end_field.len()..]].concat();
    for c in flags.chars() {
        match c {
            'n' => ks.numeric = true,
            'h' => ks.human = true,
            'r' => ks.reverse = true,
            'f' => ks.fold_case = true,
            'b' => ks.ignore_blanks = true,
            _ => {}
        }
    }
    Ok(ks)
}

fn extract_key(line: &str, field: usize, sep: Option<char>) -> &str {
    if field == 0 {
        return line;
    }
    let parts: Vec<&str> = if let Some(s) = sep {
        line.split(s).collect()
    } else {
        line.split_whitespace().collect()
    };
    parts.get(field - 1).copied().unwrap_or("")
}

/// Scans the leading number of `s` (optional `-`, digits, optional `.` and
/// digits). Returns its value, whether any digit is nonzero, and the byte
/// length consumed.
fn scan_number(s: &str) -> (f64, bool, usize) {
    let bytes = s.as_bytes();
    let mut i = usize::from(bytes.first() == Some(&b'-'));
    let mut nonzero = false;
    let mut seen_dot = false;
    while let Some(&c) = bytes.get(i) {
        if c.is_ascii_digit() {
            nonzero |= c != b'0';
        } else if c == b'.' && !seen_dot {
            seen_dot = true;
        } else {
            break;
        }
        i += 1;
    }
    let value = s[..i].parse().unwrap_or(0.0);
    (value, nonzero, i)
}

/// Magnitude of the SI suffix following a nonzero number, negated for
/// negative numbers; 0 when there is no suffix or the number is zero.
fn unit_order(s: &str) -> i32 {
    let (value, nonzero, end) = scan_number(s);
    if !nonzero {
        return 0;
    }
    let order = match s.as_bytes().get(end) {
        Some(b'K' | b'k') => 1,
        Some(b'M') => 2,
        Some(b'G') => 3,
        Some(b'T') => 4,
        Some(b'P') => 5,
        Some(b'E') => 6,
        Some(b'Z') => 7,
        Some(b'Y') => 8,
        _ => 0,
    };
    if value < 0.0 { -order } else { order }
}

/// GNU `sort -h` ordering: by sign and suffix magnitude, then by value.
fn human_numeric_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let (a, b) = (a.trim_start(), b.trim_start());
    unit_order(a).cmp(&unit_order(b)).then_with(|| {
        let (na, _, _) = scan_number(a);
        let (nb, _, _) = scan_number(b);
        na.partial_cmp(&nb).unwrap_or(std::cmp::Ordering::Equal)
    })
}

#[command("sort")]
async fn cmd_sort(os: &dyn Kernel, args: &[String]) -> CommandResult {
    let mut parser = lexopt::Parser::from_args(args);
    let mut reverse = false;
    let mut numeric = false;
    let mut human = false;
    let mut unique = false;
    let mut fold_case = false;
    let mut ignore_blanks = false;
    let mut stable = false;
    let mut key = KeySpec::default();
    let mut sep: Option<char> = None;
    let mut files = Vec::new();
    while let Some(arg) = parser.next()? {
        match arg {
            Short('r') => reverse = true,
            Short('n') => numeric = true,
            Short('h') | Long("human-numeric-sort") => human = true,
            Short('u') => unique = true,
            Short('f') => fold_case = true,
            Short('b') => ignore_blanks = true,
            Short('s') => stable = true,
            Short('k') => {
                let v = parser.value()?.string()?;
                key = parse_key_spec(&v)?;
            }
            Short('t') => {
                let v = parser.value()?.string()?;
                sep = v.chars().next();
            }
            Long("help") => {
                let mut w = io::stdout()?;
                wprintln!(w, "{}", HELP)?;
                return Ok(0);
            }
            Value(val) => files.push(val.string()?),
            _ => return Err(arg.unexpected().into()),
        }
    }

    let field = key.start_field;
    // Key-level flags override global flags
    let eff_numeric = key.numeric || numeric;
    let eff_human = key.human || human;
    let eff_reverse = key.reverse || reverse;
    let eff_fold = key.fold_case || fold_case;
    let eff_blanks = key.ignore_blanks || ignore_blanks;

    let mut lines = read_lines(os, &files).await?;

    let cmp = |a: &String, b: &String| -> std::cmp::Ordering {
        let mut ka = extract_key(a, field, sep);
        let mut kb = extract_key(b, field, sep);
        if eff_blanks {
            ka = ka.trim_start();
            kb = kb.trim_start();
        }
        let ord = if eff_human {
            human_numeric_cmp(ka, kb)
        } else if eff_numeric {
            let na: f64 = ka.trim().parse().unwrap_or(0.0);
            let nb: f64 = kb.trim().parse().unwrap_or(0.0);
            na.partial_cmp(&nb).unwrap_or(std::cmp::Ordering::Equal)
        } else if eff_fold {
            ka.to_lowercase().cmp(&kb.to_lowercase())
        } else {
            ka.cmp(kb)
        };
        if eff_reverse { ord.reverse() } else { ord }
    };

    if stable {
        lines.sort_by(cmp);
    } else {
        lines.sort_unstable_by(cmp);
    }

    if unique {
        lines.dedup_by(|a, b| {
            let ka = extract_key(a, field, sep);
            let kb = extract_key(b, field, sep);
            if eff_fold {
                ka.to_lowercase() == kb.to_lowercase()
            } else {
                ka == kb
            }
        });
    }

    let mut w = io::stdout()?;
    for line in &lines {
        wprintln!(w, "{}", line)?;
    }
    Ok(0)
}
