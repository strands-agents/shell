use std::sync::Arc;

use regex::Regex;

use crate::prelude::*;

const HELP: &str = "Usage: sed [OPTIONS] [SCRIPT] [FILE...]
Stream editor for filtering and transforming text.

Options:
  -e SCRIPT  add SCRIPT to the commands to be executed
  -n         suppress automatic printing of pattern space
  -E, -r     use extended regular expressions instead of basic ones
  -i[SUFFIX] edit files in place (optionally creating backup); -i '' is the same as -i";

/// A pattern, or `None` for an empty one, which stands for the last pattern the script used.
type Pattern = Option<Arc<Regex>>;

/// A parsed address.
enum Addr {
    Line(usize),
    Last,
    Regex(Pattern),
}

/// A parsed sed command.
struct Cmd {
    addr1: Option<Addr>,
    addr2: Option<Addr>,
    negated: bool,
    op: Op,
}

enum Op {
    Sub {
        pattern: Pattern,
        replacement: Vec<Part>,
        nth: usize,
        global: bool,
        print: bool,
    },
    Delete,
    Print,
    Quit,
    Append(Option<String>), // the text, or `None` for a bare `a\\`
    Insert(Option<String>),
    Change(Option<String>),
    TranslateY(Vec<char>, Vec<char>),
    HoldAppend,        // H — append pattern to hold
    HoldReplace,       // h — copy pattern to hold
    GetAppend,         // G — append hold to pattern
    GetReplace,        // g — copy hold to pattern (not the 'g' flag!)
    Exchange,          // x — swap pattern and hold
    WriteFile(String), // w FILE
    Group(usize),      // { — the index of the command after the matching }
}

/// A piece of an `s` replacement.
enum Part {
    Text(char),
    Group(usize),
}

/// A sed script, and the place the parser is at.
struct Script {
    chars: Vec<char>,
    pos: usize,
    extended: bool,
    /// Whether an `a`, `i` or `c` needs its backslash, as on macOS.
    macos: bool,
}

impl Script {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn skip_blanks(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.pos += 1;
        }
    }

    fn number(&mut self) -> Result<usize, String> {
        let start = self.pos;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.pos += 1;
        }
        let digits: String = self.chars[start..self.pos].iter().collect();
        digits
            .parse()
            .map_err(|_| format!("sed: number out of range: {digits}"))
    }

    /// Read a pattern up to `delim`, which a `[...]` set and a backslash keep in the pattern.
    fn pattern_text(&mut self, delim: char) -> Result<String, String> {
        let mut text = String::new();
        // The place of the first member of the open `[...]` set, whose `]` is a member too
        let mut set: Option<usize> = None;
        while let Some(c) = self.peek() {
            self.pos += 1;
            match (c, set) {
                (c, None) if c == delim => return Ok(text),
                // A member of the set, unless it names a character
                ('\\', Some(_)) => match self.peek() {
                    Some(next @ ('n' | 't' | 'r' | 'f' | 'v' | 'a' | 'c' | 'd' | 'o' | 'x')) => {
                        self.pos += 1;
                        text.push(unescape(next)?);
                    }
                    Some('\\') => {
                        self.pos += 1;
                        text.push(c);
                    }
                    _ => text.push(c),
                },
                ('[', None) => {
                    text.push(c);
                    if self.peek() == Some('^') {
                        self.pos += 1;
                        text.push('^');
                    }
                    set = Some(self.pos);
                }
                // A class such as `[:alpha:]`, whose `]` does not close the set
                ('[', Some(_)) if matches!(self.peek(), Some(':' | '.' | '=')) => {
                    let kind = self.peek();
                    text.push(c);
                    loop {
                        let c = self.peek().ok_or("sed: unterminated regular expression")?;
                        self.pos += 1;
                        text.push(c);
                        if c == ']' && self.chars.get(self.pos - 2).copied() == kind {
                            break;
                        }
                    }
                }
                (']', Some(first)) if self.pos - 1 > first => {
                    text.push(c);
                    set = None;
                }
                ('\\', None) => {
                    let next = self.peek().ok_or("sed: unterminated regular expression")?;
                    self.pos += 1;
                    if next != delim {
                        text.push('\\');
                    }
                    text.push(next);
                }
                _ => text.push(c),
            }
        }
        Err("sed: unterminated regular expression".into())
    }

    fn compile(&self, text: &str, icase: bool) -> Result<Pattern, String> {
        if text.is_empty() {
            return if icase {
                Err("sed: an empty regular expression takes no 'I'".into())
            } else {
                Ok(None)
            };
        }
        let regex = regex::RegexBuilder::new(&to_regex(text, self.extended)?)
            .case_insensitive(icase)
            .dot_matches_new_line(true)
            .build()
            .map_err(|e| {
                let reason = e.to_string();
                let reason = reason.lines().last().unwrap_or_default();
                format!("sed: {text}: {}", reason.trim_start_matches("error: "))
            })?;
        Ok(Some(Arc::new(regex)))
    }

    fn addr(&mut self) -> Result<Option<Addr>, String> {
        let delim = match self.peek() {
            Some('$') => {
                self.pos += 1;
                return Ok(Some(Addr::Last));
            }
            Some(c) if c.is_ascii_digit() => return Ok(Some(Addr::Line(self.number()?))),
            Some('/') => '/',
            Some('\\') => {
                self.pos += 1;
                self.peek().ok_or("sed: unterminated regular expression")?
            }
            _ => return Ok(None),
        };
        self.pos += 1;
        let text = self.pattern_text(delim)?;
        let icase = self.peek() == Some('I');
        if icase {
            self.pos += 1;
        }
        Ok(Some(Addr::Regex(self.compile(&text, icase)?)))
    }

    fn sub(&mut self) -> Result<Op, String> {
        let delim = self.peek().ok_or("sed: unterminated 's' command")?;
        self.pos += 1;
        let text = self.pattern_text(delim)?;
        let replacement = self.replacement(delim)?;
        let mut nth = 1;
        let mut global = false;
        let mut icase = false;
        let mut print = false;
        while let Some(c) = self.peek() {
            match c {
                ';' | '}' | '\n' | '#' => break,
                'g' => global = true,
                'i' | 'I' => icase = true,
                'p' => print = true,
                ' ' | '\t' => {}
                '1'..='9' => {
                    nth = self.number()?;
                    continue;
                }
                _ => return Err(format!("sed: unknown option to 's': '{c}'")),
            }
            self.pos += 1;
        }
        let pattern = self.compile(&text, icase)?;
        if let Some(regex) = &pattern {
            check_groups(regex, &replacement).map_err(|reason| format!("sed: {reason}"))?;
        }
        Ok(Op::Sub {
            pattern,
            replacement,
            nth,
            global,
            print,
        })
    }

    /// Read the replacement of an `s`, up to `delim`.
    fn replacement(&mut self, delim: char) -> Result<Vec<Part>, String> {
        let unterminated = "sed: unterminated 's' command";
        let mut parts = Vec::new();
        loop {
            let c = self.peek().ok_or(unterminated)?;
            self.pos += 1;
            parts.push(match c {
                c if c == delim => return Ok(parts),
                '\n' => return Err(unterminated.into()),
                '&' => Part::Group(0),
                '\\' => {
                    let next = self.peek().ok_or(unterminated)?;
                    self.pos += 1;
                    match next {
                        next if next == delim => Part::Text(next),
                        '0'..='9' => Part::Group(next as usize - '0' as usize),
                        'U' | 'L' | 'E' | 'u' | 'l' => return Err(unsupported_escape(next)),
                        next => Part::Text(unescape(next)?),
                    }
                }
                c => Part::Text(c),
            });
        }
    }

    /// Read the text of an `a`, `i` or `c`, up to a newline that no backslash precedes.
    fn text_arg(&mut self) -> Result<Option<String>, String> {
        self.skip_blanks();
        if self.peek() == Some('\\') {
            self.pos += 1;
            match self.peek() {
                None => return Ok(None),
                Some('\n') => self.pos += 1,
                Some(_) => {}
            }
        } else if self.macos || matches!(self.peek(), None | Some('\n')) {
            return Err("sed: expected \\ after 'a', 'c' or 'i'".into());
        }
        let mut text = String::new();
        while let Some(c) = self.peek() {
            self.pos += 1;
            match c {
                '\n' => break,
                '\\' => {
                    if let Some(next) = self.peek() {
                        self.pos += 1;
                        text.push(unescape(next)?);
                    }
                }
                _ => text.push(c),
            }
        }
        Ok(Some(text))
    }

    /// Refuse a command that runs on into something else, such as `y/a/b/g`.
    fn end_of_command(&mut self) -> Result<(), String> {
        self.skip_blanks();
        match self.peek() {
            None | Some(';' | '}' | '\n' | '#') => Ok(()),
            Some(_) => Err("sed: extra characters after command".into()),
        }
    }

    fn parse(mut self) -> Result<Vec<Cmd>, String> {
        let mut cmds: Vec<Cmd> = Vec::new();
        let mut open_groups = Vec::new();
        loop {
            while matches!(self.peek(), Some(' ' | '\t' | '\n' | ';')) {
                self.pos += 1;
            }
            let Some(first) = self.peek() else { break };
            if first == '#' {
                while !matches!(self.peek(), None | Some('\n')) {
                    self.pos += 1;
                }
                continue;
            }
            if first == '}' {
                self.pos += 1;
                let open: usize = open_groups.pop().ok_or("sed: unexpected '}'")?;
                cmds[open].op = Op::Group(cmds.len());
                self.end_of_command()?;
                continue;
            }

            let addr1 = self.addr()?;
            self.skip_blanks();
            let addr2 = if addr1.is_some() && self.peek() == Some(',') {
                self.pos += 1;
                self.skip_blanks();
                let addr2 = self.addr()?;
                Some(addr2.ok_or("sed: expected an address after ','")?)
            } else {
                None
            };
            // `0,/re/` lets the range end on line 1; a line 0 has no other meaning
            if matches!(addr1, Some(Addr::Line(0))) && !matches!(addr2, Some(Addr::Regex(_))) {
                return Err("sed: invalid usage of line address 0".into());
            }
            self.skip_blanks();
            let negated = self.peek() == Some('!');
            if negated {
                self.pos += 1;
                self.skip_blanks();
            }

            let op_char = self.peek().ok_or("sed: missing command")?;
            self.pos += 1;
            let op = match op_char {
                '{' => {
                    open_groups.push(cmds.len());
                    Op::Group(0)
                }
                's' => self.sub()?,
                'd' => Op::Delete,
                'p' => Op::Print,
                'q' if addr2.is_some() => return Err("sed: 'q' takes one address".into()),
                'q' => Op::Quit,
                'a' => Op::Append(self.text_arg()?),
                'i' => Op::Insert(self.text_arg()?),
                'c' => Op::Change(self.text_arg()?),
                'y' => self.translate()?,
                'H' => Op::HoldAppend,
                'h' => Op::HoldReplace,
                'G' => Op::GetAppend,
                'g' => Op::GetReplace,
                'x' => Op::Exchange,
                'w' => {
                    // w FILE — read filename
                    let start = self.pos;
                    while !matches!(self.peek(), None | Some(';' | '\n')) {
                        self.pos += 1;
                    }
                    let fname: String = self.chars[start..self.pos].iter().collect();
                    if fname.trim().is_empty() {
                        return Err("sed: missing filename after 'w'".into());
                    }
                    Op::WriteFile(fname.trim().to_string())
                }
                _ => return Err(format!("sed: unknown command: '{op_char}'")),
            };
            if !matches!(
                op,
                Op::Group(_) | Op::Append(_) | Op::Insert(_) | Op::Change(_)
            ) {
                self.end_of_command()?;
            }
            cmds.push(Cmd {
                addr1,
                addr2,
                negated,
                op,
            });
        }
        if open_groups.is_empty() {
            Ok(cmds)
        } else {
            Err("sed: unmatched '{'".into())
        }
    }

    /// Read `/src/dst/` after a `y`.
    fn translate(&mut self) -> Result<Op, String> {
        let unterminated = "sed: unterminated 'y' command";
        let delim = self.peek().ok_or(unterminated)?;
        self.pos += 1;
        let mut side = || {
            let mut side = Vec::new();
            loop {
                let c = self.peek().ok_or(unterminated)?;
                self.pos += 1;
                if c == delim {
                    return Ok::<_, String>(side);
                }
                match self.peek().filter(|_| c == '\\') {
                    Some(next) if next == delim || next == '\\' => side.push(next),
                    Some('n' | 't' | 'r' | 'f' | 'v' | 'a') => {
                        side.push(unescape(self.chars[self.pos])?)
                    }
                    _ => {
                        side.push(c);
                        continue;
                    }
                }
                self.pos += 1;
            }
        };
        let (src, dst) = (side()?, side()?);
        if src.len() != dst.len() {
            return Err("sed: y: transform strings are not the same length".into());
        }
        Ok(Op::TranslateY(src, dst))
    }
}

/// Where a command's `addr1,addr2` range is.
#[derive(Clone, Copy, PartialEq)]
enum Range {
    Ahead,
    Open,
    Past,
}

/// What a script remembers from one command to the next.
struct State {
    /// The range of each command.
    ranges: Vec<Range>,
    /// The pattern that an empty one stands for.
    last_pattern: Pattern,
}

impl State {
    fn new(cmds: &[Cmd]) -> Self {
        Self {
            ranges: cmds
                .iter()
                .map(|cmd| match cmd.addr1 {
                    Some(Addr::Line(0)) => Range::Open,
                    _ => Range::Ahead,
                })
                .collect(),
            last_pattern: None,
        }
    }

    /// The pattern to match with, which an empty pattern then stands for.
    fn pattern(&mut self, pattern: &Pattern) -> std::io::Result<Arc<Regex>> {
        if pattern.is_some() {
            self.last_pattern.clone_from(pattern);
        }
        self.last_pattern
            .clone()
            .ok_or_else(|| std::io::Error::other("no previous regular expression"))
    }

    fn at(&mut self, addr: &Addr, line: &Line, text: &str) -> std::io::Result<bool> {
        Ok(match addr {
            Addr::Line(n) => line.number == *n,
            Addr::Last => line.is_last,
            Addr::Regex(pattern) => self.pattern(pattern)?.is_match(text),
        })
    }

    /// Whether the command at `index` runs on this line.
    fn selects(
        &mut self,
        index: usize,
        cmd: &Cmd,
        line: &Line,
        text: &str,
    ) -> std::io::Result<bool> {
        let selected = match (&cmd.addr1, &cmd.addr2) {
            (None, _) => true,
            (Some(addr), None) => self.at(addr, line, text)?,
            (Some(start), Some(end)) => {
                let range = self.ranges[index];
                let selected = match (start, end) {
                    (_, Addr::Line(end)) if range == Range::Open => line.number <= *end,
                    _ if range == Range::Open => true,
                    // A group can first reach the range when its first line has gone by
                    (Addr::Line(start), end) if range == Range::Ahead && line.number > *start => {
                        !matches!(end, Addr::Line(end) if line.number > *end)
                    }
                    (start, _) => self.at(start, line, text)?,
                };
                if selected || range == Range::Open {
                    let ends = match end {
                        Addr::Line(end) => line.number >= *end,
                        Addr::Last => line.is_last,
                        // A pattern is first looked for on the line after the range's first
                        Addr::Regex(_) if range != Range::Open => false,
                        Addr::Regex(_) => self.at(end, line, text)?,
                    };
                    self.ranges[index] = if ends { Range::Past } else { Range::Open };
                }
                selected
            }
        };
        Ok(selected != cmd.negated)
    }
}

fn unsupported_escape(c: char) -> String {
    format!("sed: unsupported escape: '\\{c}'")
}

/// The character that a backslash and `c` stand for in a text.
fn unescape(c: char) -> Result<char, String> {
    Ok(match c {
        'n' => '\n',
        't' => '\t',
        'r' => '\r',
        'f' => '\x0c',
        'v' => '\x0b',
        'a' => '\x07',
        // A character by its code or as a control character
        'c' | 'd' | 'o' | 'x' => return Err(unsupported_escape(c)),
        _ => c,
    })
}

/// Convert a POSIX regular expression to the syntax of the regex crate.
///
/// In a basic one, `\( \) \{ \}` (and the GNU `\+ \? \|`) are operators, while a bare
/// `( ) { } + ? |` matches itself. A `*` at the start, a `^` anywhere else and a `$` anywhere but the
/// end are literal too.
fn to_regex(pattern: &str, extended: bool) -> Result<String, String> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::with_capacity(pattern.len());
    let mut i = 0;
    // True at the start of the pattern, a group or a branch
    let mut at_start = true;
    let mut after_repeat = false;
    while let Some(&c) = chars.get(i) {
        i += 1;
        let was_start = std::mem::replace(&mut at_start, false);
        let was_repeat = std::mem::replace(&mut after_repeat, false);
        let (c, is_operator) = match c {
            '[' => {
                i = push_set(&chars, i, &mut out)?;
                continue;
            }
            '\\' => {
                let next = *chars.get(i).ok_or("sed: trailing backslash")?;
                i += 1;
                // Other things to the regex crate than to POSIX or GNU
                if matches!(next, 'A' | 'z' | 'p' | 'P' | 'u' | 'U' | '`' | '\'') {
                    return Err(unsupported_escape(next));
                }
                if !matches!(next, '(' | ')' | '{' | '}' | '+' | '?' | '|') {
                    out.push('\\');
                    out.push(next);
                    continue;
                }
                // With nothing before it to repeat, it is a plain character, as in `/^\+/`
                (
                    next,
                    !extended && !(was_start && matches!(next, '+' | '?' | '{')),
                )
            }
            '(' | ')' | '{' | '}' | '+' | '?' | '|' => (c, extended),
            '*' | '^' if !extended => (c, was_start == (c == '^')),
            '$' if !extended => {
                let rest = &chars[i..];
                let ends = rest.is_empty() || matches!(rest, ['\\', ')' | '|', ..]);
                (c, ends)
            }
            _ => {
                after_repeat = c == '*';
                out.push(c);
                continue;
            }
        };
        if !is_operator {
            out.push('\\');
            out.push(c);
            continue;
        }
        match c {
            '(' | '|' | '^' => at_start = true,
            // The regex crate reads `*?` as a short match, and POSIX has none
            '?' if was_repeat => return Err("sed: '?' after a repeat is not supported".into()),
            '*' | '+' | '?' | '}' => after_repeat = true,
            _ => {}
        }
        out.push(c);
    }
    Ok(out)
}

/// Copy the `[...]` set whose members start at `i`, and return the place after it.
fn push_set(chars: &[char], mut i: usize, out: &mut String) -> Result<usize, String> {
    out.push('[');
    if chars.get(i) == Some(&'^') {
        out.push('^');
        i += 1;
    }
    let first = i;
    loop {
        match chars.get(i..).unwrap_or_default() {
            [']', ..] if i > first => {
                out.push(']');
                return Ok(i + 1);
            }
            ['[', ':', rest @ ..] => {
                let name: String = rest.iter().take_while(|c| **c != ']').collect();
                out.push_str(&format!("[:{name}]"));
                i += name.chars().count() + 3;
            }
            _ => {
                i = push_member(chars, i, out)?;
                if matches!(chars[i..], ['-', end, ..] if end != ']') {
                    out.push('-');
                    i = push_member(chars, i + 1, out)?;
                }
            }
        }
    }
}

/// Copy the set member at `i`, such as `a` or `[.-.]`, and return the place after it.
fn push_member(chars: &[char], i: usize, out: &mut String) -> Result<usize, String> {
    let (c, next) = match *chars.get(i..).unwrap_or_default() {
        ['[', '.', c, '.', ']', ..] | ['[', '=', c, '=', ']', ..] => (c, i + 5),
        ['[', '.' | '=', ..] => return Err("sed: unsupported name in a set".into()),
        [c, ..] => (c, i + 1),
        [] => return Err("sed: unterminated '['".into()),
    };
    // Operators inside a set of the regex crate
    if matches!(c, '[' | ']' | '\\' | '^' | '-' | '&' | '~') {
        out.push('\\');
    }
    out.push(c);
    Ok(next)
}

/// Refuse a replacement such as `\1` when the pattern has no group 1.
fn check_groups(regex: &Regex, replacement: &[Part]) -> Result<(), &'static str> {
    let groups = regex.captures_len();
    if replacement
        .iter()
        .any(|part| matches!(part, Part::Group(n) if *n >= groups))
    {
        return Err("the replacement names a group the pattern lacks");
    }
    Ok(())
}

/// Replace match number `nth`, and with `global` each match after it.
fn substitute(
    text: &str,
    regex: &Regex,
    replacement: &[Part],
    nth: usize,
    global: bool,
) -> Option<String> {
    let mut out = String::new();
    let mut copied = None;
    for caps in regex.captures_iter(text).skip(nth - 1) {
        let found = caps.get(0).expect("group 0 is the whole match");
        out.push_str(&text[copied.unwrap_or(0)..found.start()]);
        for part in replacement {
            match part {
                Part::Text(c) => out.push(*c),
                Part::Group(n) => out.push_str(caps.get(*n).map_or("", |group| group.as_str())),
            }
        }
        copied = Some(found.end());
        if !global {
            break;
        }
    }
    out.push_str(&text[copied?..]);
    Some(out)
}

#[command("sed")]
async fn cmd_sed(os: &dyn Kernel, args: &[String]) -> CommandResult {
    let mut parser = lexopt::Parser::from_args(args);
    let mut scripts: Vec<String> = Vec::new();
    let mut suppress = false;
    let mut extended = false;
    let mut macos = false;
    let mut in_place: Option<Option<String>> = None; // None = not in-place, Some(None) = -i, Some(Some(suffix)) = -i.suffix
    let mut files: Vec<String> = Vec::new();

    while let Some(arg) = parser.next()? {
        match arg {
            Short('n') | Long("quiet") | Long("silent") => suppress = true,
            Short('E') | Short('r') | Long("regexp-extended") => extended = true,
            Short('e') | Long("expression") => {
                scripts.push(parser.value()?.to_string_lossy().into_owned())
            }
            Short('i') | Long("in-place") => {
                let suffix = parser.optional_value();
                in_place = Some(suffix.map(|v| v.to_string_lossy().into_owned()));
                // The macOS spelling `-i ''` gives an empty suffix as its own argument
                if let Some(mut rest) = parser.try_raw_args() {
                    macos |= rest.next_if(|arg| arg.is_empty()).is_some();
                }
            }
            // Each file is edited on its own, and output is not held back, with or without these
            Short('s') | Long("separate") | Short('u') | Long("unbuffered") => {}
            Value(v) if scripts.is_empty() && files.is_empty() => {
                scripts.push(v.to_string_lossy().into_owned());
            }
            Value(v) => files.push(v.to_string_lossy().into_owned()),
            Long("help") => {
                let mut w = io::stdout()?;
                wprintln!(w, "{HELP}")?;
                return Ok(0);
            }
            _ => return Err(arg.unexpected().into()),
        }
    }

    if scripts.is_empty() {
        let mut w = io::stderr()?;
        wprintln!(w, "sed: no script specified")?;
        return Ok(1);
    }

    let combined = scripts.join("\n");
    let script = Script {
        chars: combined.chars().collect(),
        pos: 0,
        extended,
        macos,
    };
    // A first line `#n` is the option `-n`
    suppress |= combined == "#n" || combined.starts_with("#n\n");
    let cmds = match script.parse() {
        Ok(c) => c,
        Err(e) => {
            let mut w = io::stderr()?;
            wprintln!(w, "{e}")?;
            return Ok(1);
        }
    };

    // What each `w` writes, from every input file
    let mut written = WrittenFiles::new();
    for cmd in &cmds {
        if let Op::WriteFile(fname) = &cmd.op {
            written.insert(fname.clone(), Vec::new());
        }
    }

    let mut ew = None;
    if files.is_empty() && in_place.is_none() {
        let r = io::stdin()?;
        let mut out = Lines::new(io::stdout()?);
        process_stream(r, &mut out, &mut written, &cmds, suppress).await?;
    } else if files.is_empty() {
        // -i with no files is a no-op
    } else if let Some(suffix) = in_place.as_ref() {
        for file in &files {
            // Read entire file
            let fd = match io::open(os, file, OpenFlags::read()).await {
                Ok(fd) => fd,
                Err(e) => {
                    if ew.is_none() {
                        ew = Some(io::stderr()?);
                    }
                    let ew = ew.as_mut().expect("stderr was just taken");
                    wprintln!(ew, "strands-shell: sed: {}", e)?;
                    continue;
                }
            };
            let mut r = io::take_reader(fd)?;
            let max_output = io::with_process(|p| p.max_output);
            let content_str = crate::os::read_to_string_limited(&mut r, max_output).await?;
            let content = content_str.into_bytes();

            // Process
            let mut out = Lines::new(Vec::new());
            process_stream(content.as_slice(), &mut out, &mut written, &cmds, suppress).await?;

            // Create backup if suffix given
            if let Some(suf) = suffix {
                let backup = format!("{file}{suf}");
                let bfd = io::open(os, &backup, OpenFlags::write()).await?;
                let mut bw = io::take_writer(bfd)?;
                bw.write_all(&content).await?;
            }

            // Write back
            let wfd = io::open(os, file, OpenFlags::write()).await?;
            let mut fw = io::take_writer(wfd)?;
            fw.write_all(&out.writer).await?;
        }
    } else {
        let mut out = Lines::new(io::stdout()?);
        for file in &files {
            let fd = match io::open(os, file, OpenFlags::read()).await {
                Ok(fd) => fd,
                Err(e) => {
                    if ew.is_none() {
                        ew = Some(io::stderr()?);
                    }
                    let ew = ew.as_mut().expect("stderr was just taken");
                    wprintln!(ew, "strands-shell: sed: {}", e)?;
                    continue;
                }
            };
            let r = io::take_reader(fd)?;
            process_stream(r, &mut out, &mut written, &cmds, suppress).await?;
        }
    }

    for (fname, data) in &written {
        let fd = io::open(os, fname, OpenFlags::write()).await?;
        let mut fw = io::take_writer(fd)?;
        fw.write_all(data).await?;
    }

    Ok(if ew.is_some() { 2 } else { 0 })
}

type WrittenFiles = std::collections::HashMap<String, Vec<u8>>;

/// One input line, without its newline.
struct Line {
    text: String,
    number: usize,
    is_last: bool,
    has_newline: bool,
}

/// Writes lines, and leaves off a newline that the input lacks until more output follows.
struct Lines<W> {
    writer: W,
    owes_newline: bool,
}

impl<W: AsyncWriteExt + Unpin> Lines<W> {
    fn new(writer: W) -> Self {
        Self {
            writer,
            owes_newline: false,
        }
    }

    async fn finish_line(&mut self) -> std::io::Result<()> {
        if std::mem::take(&mut self.owes_newline) {
            self.writer.write_all(b"\n").await?;
        }
        Ok(())
    }

    async fn write(&mut self, text: &str, has_newline: bool) -> std::io::Result<()> {
        self.finish_line().await?;
        self.writer.write_all(text.as_bytes()).await?;
        if has_newline {
            self.writer.write_all(b"\n").await?;
        }
        self.owes_newline = !has_newline;
        Ok(())
    }
}

async fn read_lines<R: AsyncReadExt + Unpin>(reader: R) -> std::io::Result<Vec<Line>> {
    let mut reader = BufReader::new(reader);
    let mut lines: Vec<Line> = Vec::new();
    loop {
        let mut text = String::new();
        if reader.read_line(&mut text).await? == 0 {
            break;
        }
        let has_newline = text.ends_with('\n');
        if has_newline {
            text.pop();
        }
        lines.push(Line {
            text,
            number: lines.len() + 1,
            is_last: false,
            has_newline,
        });
    }
    if let Some(last) = lines.last_mut() {
        last.is_last = true;
    }
    Ok(lines)
}

async fn process_stream<R: AsyncReadExt + Unpin, W: AsyncWriteExt + Unpin>(
    reader: R,
    out: &mut Lines<W>,
    written: &mut WrittenFiles,
    cmds: &[Cmd],
    suppress: bool,
) -> std::io::Result<()> {
    let mut state = State::new(cmds);
    let mut hold = String::new();

    for line in read_lines(reader).await? {
        let mut current = line.text.clone();
        let mut deleted = false;
        let mut quit = false;
        let mut append_after = Vec::new();

        let mut next = 0;
        while let Some(cmd) = cmds.get(next) {
            let index = next;
            next += 1;
            if !state.selects(index, cmd, &line, &current)? {
                if let Op::Group(end) = cmd.op {
                    next = end;
                }
                continue;
            }

            match &cmd.op {
                Op::Group(_) => {}
                Op::Sub {
                    pattern,
                    replacement,
                    nth,
                    global,
                    print,
                } => {
                    let regex = state.pattern(pattern)?;
                    check_groups(&regex, replacement).map_err(std::io::Error::other)?;
                    if let Some(result) = substitute(&current, &regex, replacement, *nth, *global) {
                        current = result;
                        if *print {
                            out.write(&current, line.has_newline).await?;
                        }
                    }
                }
                Op::Delete => {
                    deleted = true;
                    break;
                }
                Op::Print => out.write(&current, line.has_newline).await?,
                Op::Quit => {
                    quit = true;
                    break;
                }
                Op::Append(text) => append_after.push(text),
                Op::Insert(text) => {
                    if let Some(text) = text {
                        out.write(text, true).await?;
                    }
                }
                Op::Change(text) => {
                    // A range becomes the text once, at its end
                    if let Some(text) = text
                        && state.ranges[index] != Range::Open
                    {
                        out.write(text, true).await?;
                    }
                    deleted = true;
                    break;
                }
                Op::TranslateY(src, dst) => {
                    current = current
                        .chars()
                        .map(|c| {
                            src.iter()
                                .position(|&s| s == c)
                                .map(|i| dst[i])
                                .unwrap_or(c)
                        })
                        .collect();
                }
                Op::HoldAppend => {
                    hold.push('\n');
                    hold.push_str(&current);
                }
                Op::HoldReplace => {
                    hold = current.clone();
                }
                Op::GetAppend => {
                    current.push('\n');
                    current.push_str(&hold);
                }
                Op::GetReplace => {
                    current = hold.clone();
                }
                Op::Exchange => {
                    std::mem::swap(&mut current, &mut hold);
                }
                Op::WriteFile(fname) => {
                    let entry = written.entry(fname.clone()).or_default();
                    entry.extend_from_slice(current.as_bytes());
                    entry.push(b'\n');
                }
            }
        }

        if !deleted && !suppress {
            out.write(&current, line.has_newline).await?;
        }
        for text in append_after {
            match text {
                Some(text) => out.write(text, true).await?,
                None => out.finish_line().await?,
            }
        }
        if quit {
            break;
        }
    }

    Ok(())
}
