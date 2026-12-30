use std::cmp::Ordering;

use crate::prelude::*;

const HELP: &str = "Usage: sort [OPTIONS] [FILE]...
Sort lines of text. With no FILE, or when FILE is -, read standard input.

Options:
  -r    reverse the result of comparisons
  -n    compare according to string numerical value
  -h    compare human readable numbers (e.g., 2K 1G)
  -k KEY    sort by KEY, START[,END], where each is FIELD[.CHAR][bfhnr];
            a later -k decides between lines that are equal so far
  -t SEP    use SEP as field separator
  -o FILE   write the result to FILE, which can be one of the inputs
  -c    check that the input is sorted, and name the first line that is not
  -C    like -c, but print nothing
  -s    stabilize sort by disabling last-resort comparison
  -u    output only the first of the lines that compare equal
  -f    fold lower case to upper case for comparison
  -b    ignore leading blanks in sort keys";

/// How a key is compared.
#[derive(Clone, Copy, Default, PartialEq)]
struct Order {
    numeric: bool,
    human: bool,
    reverse: bool,
    fold_case: bool,
    ignore_blanks: bool,
}

impl Order {
    /// Turn on what the option letter `c` stands for. False if it stands for nothing here.
    fn set(&mut self, c: char) -> bool {
        match c {
            'n' => self.numeric = true,
            'h' => self.human = true,
            'r' => self.reverse = true,
            'f' => self.fold_case = true,
            'b' => self.ignore_blanks = true,
            _ => return false,
        }
        true
    }

    fn compare(&self, a: &[u8], b: &[u8]) -> Ordering {
        let order = if self.human || self.numeric {
            let (a, b) = (Number::read(a), Number::read(b));
            if self.human {
                a.unit.cmp(&b.unit).then_with(|| a.compare(&b))
            } else {
                a.compare(&b)
            }
        } else if self.fold_case {
            let upper = |s: &[u8]| s.to_ascii_uppercase();
            upper(a).cmp(&upper(b))
        } else {
            a.cmp(b)
        };
        if self.reverse { order.reverse() } else { order }
    }
}

/// The number that a key starts with, as digits, so that a long one keeps its value.
struct Number<'a> {
    negative: bool,
    /// Without leading zeros.
    integer: &'a [u8],
    /// Without trailing zeros.
    fraction: &'a [u8],
    /// The power of 1000 or 1024 that the suffix names, below zero for a negative number.
    unit: isize,
}

impl<'a> Number<'a> {
    fn read(key: &'a [u8]) -> Self {
        let s = &key[count_blanks(key)..];
        let (minus, s) = match s.strip_prefix(b"-") {
            Some(rest) => (true, rest),
            None => (false, s),
        };
        let digits = |s: &[u8]| s.iter().take_while(|c| c.is_ascii_digit()).count();
        let (integer, mut rest) = s.split_at(digits(s));
        let mut fraction = &rest[..0];
        if let Some(after_dot) = rest.strip_prefix(b".") {
            (fraction, rest) = after_dot.split_at(digits(after_dot));
        }
        let zeros = |s: &mut dyn Iterator<Item = &u8>| s.take_while(|&&c| c == b'0').count();
        let integer = &integer[zeros(&mut integer.iter())..];
        let fraction = &fraction[..fraction.len() - zeros(&mut fraction.iter().rev())];
        let is_zero = integer.is_empty() && fraction.is_empty();
        let unit = rest.first().filter(|_| !is_zero).map_or(0, |c| {
            let units = b"KMGTPEZY";
            let c = if *c == b'k' { &b'K' } else { c };
            units.iter().position(|u| u == c).map_or(0, |i| i + 1) as isize
        });
        Number {
            negative: minus && !is_zero,
            integer,
            fraction,
            unit: if minus { -unit } else { unit },
        }
    }

    fn compare(&self, other: &Number) -> Ordering {
        let size = (self.integer.len(), self.integer, self.fraction).cmp(&(
            other.integer.len(),
            other.integer,
            other.fraction,
        ));
        match (self.negative, other.negative) {
            (false, false) => size,
            (true, true) => size.reverse(),
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
        }
    }
}

/// One end of a key: `FIELD[.CHAR]`, with the options that follow it.
#[derive(Default)]
struct KeyEnd {
    /// From 0.
    field: usize,
    /// How many characters of the field come before a start, or up to an end. An end with none
    /// takes the whole field.
    chars: usize,
    skip_blanks: bool,
}

/// The part of a line that one `-k` names.
#[derive(Default)]
struct Key {
    start: KeyEnd,
    end: Option<KeyEnd>,
    order: Order,
}

impl Key {
    /// Read `START[,END]`. A key with no options of its own takes those of `global`.
    fn parse(spec: &str, global: Order) -> Option<Self> {
        let (start, end) = match spec.split_once(',') {
            Some((start, end)) => (start, Some(end)),
            None => (spec, None),
        };
        let mut order = Order::default();
        let mut key = Key {
            start: KeyEnd::parse(start, 1, &mut order)?,
            end: match end {
                Some(end) => Some(KeyEnd::parse(end, 0, &mut order)?),
                None => None,
            },
            order,
        };
        if key.order == Order::default() {
            key.order = global;
            key.start.skip_blanks = global.ignore_blanks;
            if let Some(end) = &mut key.end {
                end.skip_blanks = global.ignore_blanks;
            }
        }
        // `.1` is the first character, so none comes before it
        key.start.chars = key.start.chars.checked_sub(1)?;
        Some(key)
    }

    fn of<'a>(&self, line: &'a [u8], separator: Option<u8>) -> &'a [u8] {
        let start = field(line, self.start.field, separator).start;
        let start = self.start.advance(line, start);
        let end = match &self.end {
            None => line.len(),
            Some(end) => {
                let field = field(line, end.field, separator);
                if end.chars == 0 {
                    field.end
                } else {
                    end.advance(line, field.start)
                }
            }
        };
        &line[start..end.max(start)]
    }
}

impl KeyEnd {
    fn parse(spec: &str, default_chars: usize, order: &mut Order) -> Option<Self> {
        let place = spec.trim_end_matches(|c: char| c.is_ascii_alphabetic());
        let mut own = Order::default();
        for c in spec[place.len()..].chars() {
            if !own.set(c) || !order.set(c) {
                return None;
            }
        }
        let (field, chars) = match place.split_once('.') {
            Some((field, chars)) => (field, chars.parse().ok()?),
            None => (place, default_chars),
        };
        Some(KeyEnd {
            field: field.parse::<usize>().ok()?.checked_sub(1)?,
            chars,
            skip_blanks: own.ignore_blanks,
        })
    }

    /// The place in `line` that is this many characters after `from`.
    fn advance(&self, line: &[u8], from: usize) -> usize {
        let blanks = if self.skip_blanks {
            count_blanks(&line[from..])
        } else {
            0
        };
        (from + blanks).saturating_add(self.chars).min(line.len())
    }
}

fn count_blanks(s: &[u8]) -> usize {
    s.iter().take_while(|c| matches!(c, b' ' | b'\t')).count()
}

/// Where the field `n`, from 0, is in `line`. With no separator, a field starts with the blanks
/// before it.
fn field(line: &[u8], n: usize, separator: Option<u8>) -> std::ops::Range<usize> {
    let mut start = 0;
    for i in 0.. {
        let rest = &line[start..];
        let len = match separator {
            Some(separator) => rest.iter().position(|&c| c == separator),
            None => {
                let blanks = count_blanks(rest);
                let word = |c: &u8| matches!(c, b' ' | b'\t');
                rest[blanks..].iter().position(word).map(|len| blanks + len)
            }
        };
        let end = len.map_or(line.len(), |len| start + len);
        if i == n {
            return start..end;
        }
        if len.is_none() {
            break;
        }
        start = end + usize::from(separator.is_some());
    }
    line.len()..line.len()
}

/// The lines of the files, or of standard input when there are none.
async fn read_lines(os: &dyn Kernel, files: &[String]) -> std::io::Result<Vec<Vec<u8>>> {
    let mut lines = Vec::new();
    let stdin = ["-".to_string()];
    for path in if files.is_empty() { &stdin } else { files } {
        let reader = if path == "-" {
            io::stdin()?
        } else {
            io::take_reader(io::open(os, path, OpenFlags::read()).await?)?
        };
        let mut reader = BufReader::new(reader);
        loop {
            let mut line = Vec::new();
            if reader.read_until(b'\n', &mut line).await? == 0 {
                break;
            }
            if line.last() == Some(&b'\n') {
                line.pop();
            }
            lines.push(line);
        }
    }
    Ok(lines)
}

#[command("sort")]
async fn cmd_sort(os: &dyn Kernel, args: &[String]) -> CommandResult {
    match sort(os, args).await {
        Ok(status) => Ok(status),
        // 1 is the answer of `-c` for lines out of order
        Err(e) => {
            wprintln!(io::stderr()?, "sort: {e}")?;
            Ok(2)
        }
    }
}

async fn sort(os: &dyn Kernel, args: &[String]) -> CommandResult {
    let mut parser = lexopt::Parser::from_args(args);
    let mut global = Order::default();
    let mut unique = false;
    let mut stable = false;
    let mut check = None;
    let mut key_specs = Vec::new();
    let mut separator = None;
    let mut output = None;
    let mut files = Vec::new();
    while let Some(arg) = parser.next()? {
        match arg {
            Short('u') | Long("unique") => unique = true,
            Short('s') | Long("stable") => stable = true,
            Short(c @ ('c' | 'C')) => check = Some(c),
            Short('k') | Long("key") => key_specs.push(parser.value()?.string()?),
            Short('o') | Long("output") => output = Some(parser.value()?.string()?),
            Short('t') | Long("field-separator") => {
                let value = parser.value()?.string()?;
                let &[byte] = value.as_bytes() else {
                    return Err(format!("the separator must be one character: '{value}'").into());
                };
                separator = Some(byte);
            }
            Short(c) if global.set(c) => {}
            Long("reverse") => global.reverse = true,
            Long("numeric-sort") => global.numeric = true,
            Long("human-numeric-sort") => global.human = true,
            Long("ignore-case") => global.fold_case = true,
            Long("ignore-leading-blanks") => global.ignore_blanks = true,
            Long("help") => {
                wprintln!(io::stdout()?, "{}", HELP)?;
                return Ok(0);
            }
            Value(val) => files.push(val.string()?),
            _ => return Err(arg.unexpected().into()),
        }
    }
    if key_specs.is_empty() {
        key_specs.push("1".into());
    }
    let mut keys = Vec::new();
    for spec in &key_specs {
        let key = Key::parse(spec, global).ok_or_else(|| format!("invalid key: '{spec}'"))?;
        if key.order.numeric && key.order.human {
            return Err("options '-h' and '-n' are incompatible".into());
        }
        keys.push(key);
    }

    let compare_keys = |a: &Vec<u8>, b: &Vec<u8>| {
        let compare = |key: &Key| {
            key.order
                .compare(key.of(a, separator), key.of(b, separator))
        };
        keys.iter()
            .map(compare)
            .find(|o| o.is_ne())
            .unwrap_or(Ordering::Equal)
    };
    let compare = |a: &Vec<u8>, b: &Vec<u8>| {
        compare_keys(a, b).then_with(|| match (stable || unique, global.reverse) {
            (true, _) => Ordering::Equal,
            (false, true) => b.cmp(a),
            (false, false) => a.cmp(b),
        })
    };

    let mut lines = read_lines(os, &files).await?;
    if let Some(check) = check {
        let bad = lines.windows(2).position(|pair| {
            let order = compare(&pair[0], &pair[1]);
            order.is_gt() || unique && order.is_eq()
        });
        if let (Some(i), 'c') = (bad, check) {
            let file = files.first().map_or("-", String::as_str);
            let line = String::from_utf8_lossy(&lines[i + 1]);
            wprintln!(io::stderr()?, "sort: {file}:{}: disorder: {line}", i + 2)?;
        }
        return Ok(i32::from(bad.is_some()));
    }

    lines.sort_by(compare);
    if unique {
        lines.dedup_by(|a, b| compare_keys(a, b).is_eq());
    }

    let mut w = match output {
        Some(path) => io::take_writer(io::open(os, &path, OpenFlags::write()).await?)?,
        None => io::stdout()?,
    };
    for mut line in lines {
        line.push(b'\n');
        w.write_all(&line).await?;
    }
    Ok(0)
}
