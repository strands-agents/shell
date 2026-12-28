use crate::os;
use crate::prelude::*;

const HELP: &str = "Usage: grep [OPTIONS] PATTERN [FILE...]
Search for PATTERN in each FILE or standard input.

Options:
  -i, --ignore-case         ignore case distinctions
  -v, --invert-match        select non-matching lines
  -c, --count               print only a count of matching lines
  -l, --files-with-matches  print only names of files with matches
  -L, --files-without-match print only names of files without matches
  -n, --line-number         prefix each line with line number
  -r, -R, --recursive       recursively search directories
  -w, --word-regexp         match whole words only
  -x, --line-regexp         match whole lines only
  -F, --fixed-strings       interpret PATTERN as fixed string
  -E, --extended-regexp     interpret PATTERN as extended regex (default)
  -P, --perl-regexp         interpret PATTERN as a Perl-compatible subset
                            (Rust regex engine; no lookaround, backreferences,
                            atomic groups, possessive quantifiers, \\K or (?x))
  -e, --regexp PATTERN      use PATTERN for matching
  -q, --quiet, --silent     suppress all output
  -H, --with-filename       print filename with matches
  -h, --no-filename         suppress filename prefix
  -o, --only-matching       show only the matching part
  -a, --text                process a binary file as if it were text
  -I                        ignore binary files (treat as non-matching)
  --binary-files=TYPE       binary, text, or without-match
  -m, --max-count NUM       stop after NUM matches per file
  -A, --after-context NUM   print NUM lines after match
  -B, --before-context NUM  print NUM lines before match
  -C, --context NUM         print NUM lines before and after match
  --include=GLOB            search only files matching GLOB
  --exclude=GLOB            skip files matching GLOB
  --exclude-dir=DIR         skip directories matching DIR";

/// How to treat input that looks binary (NUL byte or invalid UTF-8).
#[derive(Clone, Copy, PartialEq, Eq)]
enum BinaryFiles {
    /// Report "binary file matches" instead of printing the lines.
    Binary,
    /// Print every line, decoding invalid bytes lossily (captured output must be UTF-8).
    Text,
    /// Treat files containing NUL as if they had no matches.
    WithoutMatch,
}

struct Opts {
    patterns: Vec<String>,
    files: Vec<String>,
    ignore_case: bool,
    invert: bool,
    count: bool,
    list: bool,
    list_non_matching: bool,
    line_number: bool,
    recursive: bool,
    word_regexp: bool,
    line_regexp: bool,
    fixed: bool,
    extended: bool,
    perl: bool,
    quiet: bool,
    with_filename: Option<bool>,
    only_matching: bool,
    max_count: Option<u64>,
    binary_files: BinaryFiles,
    after_context: usize,
    before_context: usize,
    include: Vec<String>,
    exclude: Vec<String>,
    exclude_dir: Vec<String>,
}

fn parse_args(args: &[String]) -> Result<Option<Opts>, Box<dyn std::error::Error + Send + Sync>> {
    let mut opts = Opts {
        patterns: Vec::new(),
        files: Vec::new(),
        ignore_case: false,
        invert: false,
        count: false,
        list: false,
        list_non_matching: false,
        line_number: false,
        recursive: false,
        word_regexp: false,
        line_regexp: false,
        fixed: false,
        extended: false,
        perl: false,
        quiet: false,
        with_filename: None,
        only_matching: false,
        max_count: None,
        binary_files: BinaryFiles::Binary,
        after_context: 0,
        before_context: 0,
        include: Vec::new(),
        exclude: Vec::new(),
        exclude_dir: Vec::new(),
    };
    let mut parser = lexopt::Parser::from_args(args);
    while let Some(arg) = parser.next()? {
        match arg {
            Short('i') | Long("ignore-case") => opts.ignore_case = true,
            Short('v') | Long("invert-match") => opts.invert = true,
            Short('c') | Long("count") => opts.count = true,
            Short('l') | Long("files-with-matches") => opts.list = true,
            Short('L') | Long("files-without-match") => opts.list_non_matching = true,
            Short('n') | Long("line-number") => opts.line_number = true,
            Short('r') | Short('R') | Long("recursive") => opts.recursive = true,
            Short('w') | Long("word-regexp") => opts.word_regexp = true,
            Short('x') | Long("line-regexp") => opts.line_regexp = true,
            Short('F') | Long("fixed-strings") => opts.fixed = true,
            Short('E') | Long("extended-regexp") => opts.extended = true,
            Short('P') | Long("perl-regexp") => opts.perl = true,
            Short('e') | Long("regexp") => opts.patterns.push(parser.value()?.string()?),
            Short('q') | Long("quiet") | Long("silent") => opts.quiet = true,
            Short('H') | Long("with-filename") => opts.with_filename = Some(true),
            Short('h') | Long("no-filename") => opts.with_filename = Some(false),
            Short('o') | Long("only-matching") => opts.only_matching = true,
            Short('m') | Long("max-count") => opts.max_count = Some(parser.value()?.parse()?),
            Short('a') | Long("text") => opts.binary_files = BinaryFiles::Text,
            Short('I') => opts.binary_files = BinaryFiles::WithoutMatch,
            Long("binary-files") => {
                opts.binary_files = match parser.value()?.string()?.as_str() {
                    "binary" => BinaryFiles::Binary,
                    "text" => BinaryFiles::Text,
                    "without-match" => BinaryFiles::WithoutMatch,
                    other => {
                        return Err(
                            format!("invalid argument '{other}' for '--binary-files'").into()
                        );
                    }
                };
            }
            Short('A') | Long("after-context") => opts.after_context = parser.value()?.parse()?,
            Short('B') | Long("before-context") => opts.before_context = parser.value()?.parse()?,
            Short('C') | Long("context") => {
                let n: usize = parser.value()?.parse()?;
                opts.before_context = n;
                opts.after_context = n;
            }
            Long("include") => opts.include.push(parser.value()?.string()?),
            Long("exclude") => opts.exclude.push(parser.value()?.string()?),
            Long("exclude-dir") => opts.exclude_dir.push(parser.value()?.string()?),
            Long("help") => return Ok(None),
            Value(val) => {
                let s = val.string()?;
                if opts.patterns.is_empty() && opts.files.is_empty() {
                    opts.patterns.push(s);
                } else {
                    opts.files.push(s);
                }
            }
            _ => return Err(arg.unexpected().into()),
        }
    }
    if opts.patterns.is_empty() {
        return Err("grep: no pattern specified".into());
    }
    Ok(Some(opts))
}

fn build_regex(
    opts: &Opts,
) -> Result<regex::bytes::Regex, Box<dyn std::error::Error + Send + Sync>> {
    let combined = if opts.fixed {
        opts.patterns
            .iter()
            .map(|p| regex::escape(p))
            .collect::<Vec<_>>()
            .join("|")
    } else {
        opts.patterns.join("|")
    };
    let mut pat = combined;
    if opts.word_regexp {
        pat = format!(r"\b(?:{})\b", pat);
    }
    if opts.line_regexp {
        pat = format!("^(?:{})$", pat);
    }
    let re = regex::bytes::RegexBuilder::new(&pat)
        .case_insensitive(opts.ignore_case)
        .build()?;
    Ok(re)
}

/// Rewrites a PCRE pattern for the `regex` crate. Constructs the crate cannot honour are
/// refused by name, including ones it would accept with a different meaning (possessive
/// quantifiers parse as nested repetition, `--` in a class is set difference). PCRE literals the
/// crate reads as syntax (`\<`, `\>`, a stray `{`, and `&`, `~`, `[` in a class) are made literal.
fn perl_to_rust_regex(pat: &str) -> Result<String, &'static str> {
    #[derive(PartialEq)]
    enum Last {
        Start,
        Atom,
        Quant,
        Suffix,
    }
    let c: Vec<char> = pat.chars().collect();
    let mut out = String::with_capacity(pat.len());
    let mut i = 0;
    let mut last = Last::Start;
    while i < c.len() {
        match c[i] {
            '\\' => {
                match c.get(i + 1) {
                    Some('1'..='9') | Some('g') | Some('k') => return Err("backreference"),
                    Some('K') => return Err("match reset \\K"),
                    Some('x' | 'p' | 'P' | 'N' | 'o') if c.get(i + 2) == Some(&'{') => {
                        while i < c.len() && c[i] != '}' {
                            out.push(c[i]);
                            i += 1;
                        }
                        if i < c.len() {
                            out.push('}');
                        }
                    }
                    Some(&ch) => {
                        push_perl_escape(&mut out, ch);
                        i += 1;
                    }
                    None => out.push('\\'),
                }
                last = Last::Atom;
            }
            '[' => {
                out.push('[');
                i += 1;
                if c.get(i) == Some(&'^') {
                    out.push('^');
                    i += 1;
                }
                // A leading `]` is literal.
                if c.get(i) == Some(&']') {
                    out.push_str("\\]");
                    i += 1;
                }
                while i < c.len() && c[i] != ']' {
                    match c[i] {
                        '\\' => match c.get(i + 1) {
                            Some(&ch) => {
                                push_perl_escape(&mut out, ch);
                                i += 1;
                            }
                            None => out.push('\\'),
                        },
                        '[' if c.get(i + 1) == Some(&':') => {
                            while i < c.len() && !(c[i] == ':' && c.get(i + 1) == Some(&']')) {
                                out.push(c[i]);
                                i += 1;
                            }
                            if i < c.len() {
                                out.push_str(":]");
                                i += 1;
                            }
                        }
                        '-' if c.get(i + 1) == Some(&'-') => {
                            return Err("'--' in a character class");
                        }
                        ch @ ('&' | '~' | '[') => {
                            out.push('\\');
                            out.push(ch);
                        }
                        ch => out.push(ch),
                    }
                    i += 1;
                }
                if i < c.len() {
                    out.push(']');
                }
                last = Last::Atom;
            }
            '(' => {
                out.push('(');
                if c.get(i + 1) == Some(&'?') {
                    let rest: String = c[i + 2..].iter().take(3).collect();
                    if rest.starts_with('=') || rest.starts_with('!') {
                        return Err("lookahead");
                    }
                    if rest.starts_with("<=") || rest.starts_with("<!") {
                        return Err("lookbehind");
                    }
                    if rest.starts_with('>') {
                        return Err("atomic group");
                    }
                    if rest.starts_with("P=") {
                        return Err("backreference");
                    }
                    // Extended mode treats spaces and `#` in classes differently in each engine.
                    let flags: String = c[i + 2..]
                        .iter()
                        .take_while(|ch| ch.is_ascii_alphabetic() || **ch == '-')
                        .collect();
                    let ends_flags =
                        matches!(c.get(i + 2 + flags.chars().count()), Some(')' | ':'));
                    if ends_flags && flags.contains('x') {
                        return Err("(?x)");
                    }
                    out.push('?');
                    i += 1;
                }
                last = Last::Start;
            }
            '|' => {
                out.push('|');
                last = Last::Start;
            }
            '*' | '+' | '?' if last == Last::Quant => {
                if c[i] == '+' {
                    return Err("possessive quantifier");
                }
                out.push(c[i]);
                last = Last::Suffix;
            }
            ch @ ('*' | '+' | '?') => {
                out.push(ch);
                last = Last::Quant;
            }
            '{' => {
                let close = c[i..].iter().position(|&ch| ch == '}');
                let counted = close.is_some_and(|n| {
                    let body: String = c[i + 1..i + n].iter().collect();
                    let mut parts = body.splitn(2, ',');
                    let lo = parts.next().unwrap_or("");
                    let hi = parts.next().unwrap_or("");
                    lo.chars().chain(hi.chars()).all(|d| d.is_ascii_digit())
                        && (!lo.is_empty() || !hi.is_empty())
                });
                match close {
                    Some(n) if counted => {
                        out.extend(&c[i..=i + n]);
                        i += n;
                        last = Last::Quant;
                    }
                    _ => {
                        // PCRE reads a `{` that starts no counted quantifier as a literal.
                        out.push_str("\\{");
                        last = Last::Atom;
                    }
                }
            }
            ch => {
                out.push(ch);
                last = Last::Atom;
            }
        }
        i += 1;
    }
    Ok(out)
}

/// Writes the escape `\ch`; PCRE's `\<` and `\>` are literals, which the crate spells `<` and `>`.
/// PCRE's `\v` includes every vertical whitespace character, not just VT.
fn push_perl_escape(out: &mut String, ch: char) {
    match ch {
        '<' | '>' => out.push(ch),
        'v' => out.push_str(r"[\x0A-\x0D\x{85}\x{2028}\x{2029}]"),
        _ => {
            out.push('\\');
            out.push(ch);
        }
    }
}

/// Builds the -P regex, refusing PCRE constructs the `regex` crate would reject or mis-match.
fn build_perl_regex(opts: &mut Opts) -> Result<regex::bytes::Regex, String> {
    if opts.fixed || opts.extended {
        return Err("conflicting matchers specified".into());
    }
    for p in &mut opts.patterns {
        *p = perl_to_rust_regex(p).map_err(|name| {
            format!(
                "-P does not support {name} (Rust regex engine); for extraction, match surrounding text with -o and trim it with sed or cut"
            )
        })?;
    }
    build_regex(opts).map_err(|e| e.to_string())
}

fn glob_matches(pattern: &str, name: &str) -> bool {
    let (p, t) = (pattern.as_bytes(), name.as_bytes());
    let (mut pi, mut ti) = (0, 0);
    // Pattern index after the last `*`, and the text index where its run ends.
    let mut star = None;
    while ti < t.len() {
        match p.get(pi) {
            Some(b'*') => {
                pi += 1;
                star = Some((pi, ti));
            }
            Some(&c) if c == b'?' || c == t[ti] => {
                pi += 1;
                ti += 1;
            }
            _ => {
                // Let the last `*` take one more byte and try again from there.
                let Some((after, end)) = star else {
                    return false;
                };
                pi = after;
                ti = end + 1;
                star = Some((pi, ti));
            }
        }
    }
    p[pi..].iter().all(|&c| c == b'*')
}

fn filename_from_path(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn file_included(path: &str, opts: &Opts) -> bool {
    let name = filename_from_path(path);
    if !opts.include.is_empty() && !opts.include.iter().any(|g| glob_matches(g, name)) {
        return false;
    }
    if opts.exclude.iter().any(|g| glob_matches(g, name)) {
        return false;
    }
    true
}

fn dir_excluded(name: &str, opts: &Opts) -> bool {
    opts.exclude_dir.iter().any(|g| glob_matches(g, name))
}

async fn collect_files_recursive(os: &dyn Kernel, path: &str, opts: &Opts, out: &mut Vec<String>) {
    let proc = io::with_process(|p| p.fork());
    let entries = match os.list_dir(&proc, path).await {
        Ok(e) => e,
        Err(_) => return,
    };
    let base = path.trim_end_matches('/');
    for entry in entries {
        if entry.is_dir {
            if dir_excluded(&entry.name, opts) {
                continue;
            }
            let child = if base == "." {
                entry.name.clone()
            } else {
                format!("{}/{}", base, entry.name)
            };
            Box::pin(collect_files_recursive(os, &child, opts, out)).await;
        } else {
            let child = if base == "." {
                entry.name.clone()
            } else {
                format!("{}/{}", base, entry.name)
            };
            if file_included(&child, opts) {
                out.push(child);
            }
        }
    }
}

async fn write_context(
    w: &mut os::FdWriter,
    prefix: &str,
    line_number: bool,
    lineno: u64,
    text: &[u8],
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if !prefix.is_empty() {
        wprint!(w, "{}-", prefix)?;
    }
    if line_number {
        wprint!(w, "{}-", lineno)?;
    }
    wprintln!(w, "{}", String::from_utf8_lossy(text))?;
    Ok(())
}

async fn grep_reader<R: tokio::io::AsyncRead + Unpin + Send>(
    reader: R,
    re: &regex::bytes::Regex,
    opts: &Opts,
    prefix: &str,
    name: &str,
    w: &mut os::FdWriter,
    ew: &mut os::FdWriter,
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
    let mut buf_reader = BufReader::with_capacity(96 * 1024, reader);
    let mut line: Vec<u8> = Vec::new();
    let mut lineno: u64 = 0;
    let mut match_count: u64 = 0;
    let mut found = false;
    let detect_binary = opts.binary_files != BinaryFiles::Text;
    // A NUL in the first 96 KiB (GNU's first buffer) marks the whole input binary; a later NUL
    // does so from its line on (GNU decides per buffer there).
    let mut file_binary = detect_binary && buf_reader.fill_buf().await?.contains(&0);
    // A matched or context line was hidden as binary, so report it on stderr.
    let mut binary_matched = false;
    let summary_only = opts.quiet || opts.list || opts.list_non_matching || opts.count;

    let use_context = opts.before_context > 0 || opts.after_context > 0;
    // Last B lines not yet written (hidden ones included), as (lineno, bytes, hidden).
    let mut before_buf: std::collections::VecDeque<(u64, Vec<u8>, bool)> =
        std::collections::VecDeque::new();
    // Line number of the last line written (0 = none); GNU's lastout.
    let mut last_printed: u64 = 0;
    let mut used = false;
    // After-context lines still owed.
    let mut pending: usize = 0;

    // A binary file is treated as non-matching under -I.
    let skip_file = file_binary && opts.binary_files == BinaryFiles::WithoutMatch;

    loop {
        if skip_file {
            break;
        }
        line.clear();
        if buf_reader.read_until(b'\n', &mut line).await? == 0 {
            break;
        }
        lineno += 1;
        let mut raw = line.as_slice();
        raw = raw.strip_suffix(b"\n").unwrap_or(raw);
        raw = raw.strip_suffix(b"\r").unwrap_or(raw);
        if detect_binary && !file_binary && raw.contains(&0) {
            file_binary = true;
            if opts.binary_files == BinaryFiles::WithoutMatch {
                // GNU counts the whole file as non-matching; printed lines stay printed.
                match_count = 0;
                found = false;
                break;
            }
        }
        // Invalid UTF-8 is matched on raw bytes but never printed unless -a.
        let invalid = detect_binary && std::str::from_utf8(raw).is_err();
        let is_binary = file_binary || invalid;
        // -o hides only matches that are themselves invalid UTF-8.
        let per_match = opts.only_matching && !opts.invert && !file_binary;
        let matched = re.is_match(raw) ^ opts.invert;
        // Hidden lines are never written but otherwise behave like normal lines.
        let hidden = is_binary && !per_match;

        if matched {
            found = true;
            match_count += 1;

            if summary_only {
                // -q/-l/-L stop at the first match (GNU done_on_match).
                let first_match_done = opts.quiet || opts.list || opts.list_non_matching;
                if first_match_done || opts.max_count.is_some_and(|max| match_count >= max) {
                    break;
                }
                continue;
            }

            if hidden && file_binary {
                binary_matched = true;
                break;
            }

            // Region start; a gap from the last written line starts a new group.
            let rs = (last_printed + 1).max(lineno.saturating_sub(opts.before_context as u64));
            // GNU's `used` is set by any selected line, hidden or not. With nothing written
            // and no -A, its lastout is still unset and never matches, so the group gets `--`.
            let lastout_unset = last_printed == 0 && opts.after_context == 0;
            if use_context && used && (lastout_unset || rs != last_printed + 1) {
                wprintln!(w, "--")?;
            }
            used = true;
            for (bno, btext, bhidden) in before_buf.drain(..) {
                if bno < rs {
                    continue;
                }
                if bhidden {
                    binary_matched |= !opts.only_matching;
                } else {
                    if !opts.only_matching {
                        write_context(w, prefix, opts.line_number, bno, &btext).await?;
                    }
                    last_printed = bno;
                }
            }

            if hidden {
                // A hidden match starts no after-context (GNU lastout does not advance).
                binary_matched = true;
                pending = 0;
            } else {
                if opts.only_matching && !opts.invert {
                    for m in re.find_iter(raw) {
                        // GNU drops the rest of the line once a match is suppressed.
                        if invalid && std::str::from_utf8(m.as_bytes()).is_err() {
                            binary_matched = true;
                            break;
                        }
                        if !prefix.is_empty() {
                            wprint!(w, "{}:", prefix)?;
                        }
                        if opts.line_number {
                            wprint!(w, "{}:", lineno)?;
                        }
                        wprintln!(w, "{}", String::from_utf8_lossy(m.as_bytes()))?;
                    }
                } else {
                    if !prefix.is_empty() {
                        wprint!(w, "{}:", prefix)?;
                    }
                    if opts.line_number {
                        wprint!(w, "{}:", lineno)?;
                    }
                    wprintln!(w, "{}", String::from_utf8_lossy(raw))?;
                }
                last_printed = lineno;
                pending = opts.after_context;
            }

            if let Some(max) = opts.max_count
                && match_count >= max
            {
                break;
            }
        } else if pending > 0 {
            if hidden {
                // GNU lastout never passes a hidden line, so it spends the rest of the context.
                pending = 0;
                binary_matched |= !opts.only_matching;
            } else {
                pending -= 1;
                // -o prints no context, but the line still counts as written.
                if !opts.only_matching {
                    write_context(w, prefix, opts.line_number, lineno, raw).await?;
                }
                last_printed = lineno;
            }
        } else if opts.before_context > 0 {
            before_buf.push_back((lineno, raw.to_vec(), hidden));
            while before_buf.len() > opts.before_context {
                before_buf.pop_front();
            }
        }
    }

    if opts.count {
        if !prefix.is_empty() {
            wprint!(w, "{}:", prefix)?;
        }
        wprintln!(w, "{}", match_count)?;
    }
    if opts.list && found {
        wprintln!(w, "{}", prefix)?;
    }
    if opts.list_non_matching && !found {
        wprintln!(w, "{}", prefix)?;
    }
    if binary_matched && !summary_only && opts.binary_files == BinaryFiles::Binary {
        wprintln!(ew, "grep: {}: binary file matches", name)?;
    }

    Ok(found)
}

#[command("grep")]
async fn cmd_grep(os: &dyn Kernel, args: &[String]) -> CommandResult {
    let mut opts = match parse_args(args) {
        Ok(Some(o)) => o,
        Ok(None) => {
            let mut w = io::stdout()?;
            wprintln!(w, "{}", HELP)?;
            return Ok(0);
        }
        Err(e) => return Err(e),
    };
    let re = if opts.perl {
        match build_perl_regex(&mut opts) {
            Ok(re) => re,
            Err(msg) => {
                // GNU exits 2 on a bad -P pattern; never fall back to matching something else.
                let mut ew = io::stderr()?;
                wprintln!(ew, "grep: {}", msg)?;
                return Ok(2);
            }
        }
    } else {
        build_regex(&opts)?
    };

    let mut files = opts.files.clone();
    if opts.recursive && files.is_empty() {
        files.push(".".into());
    }

    // Expand directories when -r
    if opts.recursive {
        let mut expanded = Vec::new();
        for f in &files {
            let proc = io::with_process(|p| p.fork());
            let st = os.stat(&proc, f).await;
            if st.is_dir {
                collect_files_recursive(os, f, &opts, &mut expanded).await;
            } else if file_included(f, &opts) {
                expanded.push(f.clone());
            }
        }
        files = expanded;
    }

    let multi = files.len() > 1 || opts.recursive;
    let show_name = opts.with_filename.unwrap_or(multi);

    let mut w = io::stdout()?;
    // stderr can only be taken once per process, so share one writer across files.
    let mut ew = io::stderr()?;
    let mut any_match = false;

    if files.is_empty() {
        // Read from stdin
        let reader = io::stdin()?;
        match grep_reader(reader, &re, &opts, "", "(standard input)", &mut w, &mut ew).await {
            Ok(matched) => any_match = matched,
            Err(e)
                if e.downcast_ref::<std::io::Error>()
                    .is_some_and(|io| io.kind() == std::io::ErrorKind::TimedOut) =>
            {
                wprintln!(ew, "strands-shell: grep: {e}")?;
                return Ok(1);
            }
            Err(e) => return Err(e),
        }
    } else {
        for path in &files {
            let fd = match io::open(os, path, OpenFlags::read()).await {
                Ok(fd) => fd,
                Err(e) => {
                    if !opts.quiet {
                        wprintln!(ew, "grep: {}: {}", path, e)?;
                    }
                    continue;
                }
            };
            let reader = io::take_reader(fd)?;
            let prefix = if show_name { path.as_str() } else { "" };
            match grep_reader(reader, &re, &opts, prefix, path, &mut w, &mut ew).await {
                Ok(true) => {
                    any_match = true;
                    if opts.quiet {
                        return Ok(0);
                    }
                }
                Ok(false) => {}
                Err(e) => {
                    // A closed stdout must stop grep, not repeat per file.
                    if e.downcast_ref::<std::io::Error>()
                        .is_some_and(|io| io.kind() == std::io::ErrorKind::BrokenPipe)
                    {
                        return Err(e);
                    }
                    if !opts.quiet {
                        wprintln!(ew, "grep: {}: {}", path, e)?;
                    }
                }
            }
        }
    }

    Ok(if any_match { 0 } else { 1 })
}

/// `egrep` is `grep -E`, like GNU's `egrep` wrapper script.
#[command("egrep")]
async fn cmd_egrep(os: &dyn Kernel, args: &[String]) -> CommandResult {
    let grep_args: Vec<String> = std::iter::once("-E".to_string())
        .chain(args.iter().cloned())
        .collect();
    cmd_grep(os, &grep_args).await
}

#[cfg(test)]
mod tests {
    use super::glob_matches;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn glob_many_stars_without_a_match_is_fast() {
        let pattern = format!("{}b", "*?".repeat(20));
        // On its own thread, so that a slow matcher fails the test instead of holding it up.
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || tx.send(glob_matches(&pattern, &"a".repeat(64))));
        assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(false));
    }

    #[test]
    fn glob_matching_rules() {
        // (pattern, name, matches)
        let cases = [
            ("", "", true),
            ("", "a", false),
            ("*", "", true),
            ("?", "", false),
            ("*ab", "ababab", true),
            ("*ab", "ababa", false),
            ("*a?c", "abababc", true),
            ("a*b*c", "a-b-b-c", true),
            ("a*b*c", "a-c-b", false),
            ("ab**", "ab", true),
            ("ab**?", "ab", false),
            ("*", ".hidden", true),
            ("[ab]1", "[ab]1", true),
            ("[ab]1", "a1", false),
            (r"\*", r"\x", true),
            (r"\*", "*", false),
            ("A*", "abc", false),
            ("?", "é", false),
            ("??", "é", true),
        ];
        for (pattern, name, expected) in cases {
            assert_eq!(glob_matches(pattern, name), expected, "{pattern} {name}");
        }
    }

    #[test]
    fn glob_long_run_of_stars_matches() {
        assert!(glob_matches(&"*".repeat(100_000), "a"));
    }
}
