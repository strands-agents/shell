//! Shell command parser (recursive descent).
//!
//! The parser preserves variable references, backticks, and quoting
//! context in the AST. Expansion happens at execution time, not parse
//! time — matching how dash/ash work.

use std::cell::Cell;

/// How many levels of nesting one command may use. The command line itself is the first level.
const MAX_NESTING: usize = 32;

thread_local! {
    /// Levels of nesting the parser is inside on this thread. Parsing never awaits.
    static NESTING: Cell<usize> = const { Cell::new(0) };
}

/// One level of nesting, left on drop.
struct NestingGuard;

impl NestingGuard {
    fn enter() -> Result<Self, String> {
        let level = NESTING.get();
        if level >= MAX_NESTING {
            return Err("nesting too deep".into());
        }
        NESTING.set(level + 1);
        Ok(Self)
    }
}

impl Drop for NestingGuard {
    fn drop(&mut self) {
        NESTING.set(NESTING.get() - 1);
    }
}

/// A part of a word, preserving quoting context for the expander.
#[derive(Debug, PartialEq, Clone)]
pub enum WordPart {
    /// Unquoted or double-quoted literal text.
    Literal(String),
    /// Single-quoted text — no expansion.
    SingleQuoted(String),
    /// `$VAR` or `${VAR}` — expanded at runtime.
    Var(String),
    /// `${var op word}` — parameter expansion with operator.
    /// Fields: (name, operator, word, colon_variant).
    /// Operators: `-`, `=`, `?`, `+`, `%`, `%%`, `#` (trim), `##` (trim), `^`, `^^`, `,`,
    /// `,,` (case), `:` (substring, word is `offset[:length]`), and `/`, `//`, `/#`, `/%`
    /// (replace, word is a `DoubleQuoted` pattern, then a `DoubleQuoted` replacement if given).
    /// `${#var}` is operator `"len"` with an empty word; an unknown operator is `"bad"`.
    VarOp(String, String, Vec<WordPart>, bool),
    /// `` `cmd` `` — command substitution, expanded at runtime.
    Backtick(String),
    /// `$(cmd)` — command substitution, expanded at runtime.
    DollarParen(String),
    /// `$((expr))` — arithmetic expansion, evaluated at runtime.
    Arith(String),
    /// `~` or `~user` — tilde expansion.
    Tilde(String),
    /// A double-quoted region containing expandable parts.
    DoubleQuoted(Vec<WordPart>),
}

/// A word is a sequence of parts that get concatenated after expansion.
pub type Word = Vec<WordPart>;

/// A single command with its arguments and optional I/O redirections.
#[derive(Debug, PartialEq, Clone)]
pub struct Command {
    pub env: Vec<(Word, Word)>,
    pub args: Vec<Word>,
    pub redirects: Vec<Redirect>,
}

#[derive(Debug, PartialEq, Clone)]
pub enum Redirect {
    /// `fd>file` (default fd=1)
    Write(u32, Word),
    /// `fd>>file` (default fd=1)
    Append(u32, Word),
    /// `fd<file` (default fd=0)
    Read(u32, Word),
    /// `fd<>file` (default fd=0)
    ReadWrite(u32, Word),
    /// `fd>|file` (default fd=1)
    Clobber(u32, Word),
    /// `fd>&target` (default fd=1)
    DupWrite(u32, Word),
    /// `fd<&target` (default fd=0)
    DupRead(u32, Word),
    /// `fd<<DELIM` / `fd<<-DELIM` — here-document (fd, delimiter, body, strip_tabs, quoted)
    HereDoc(u32, String, String, bool, bool),
}

/// A pipeline is a sequence of commands connected by pipes.
pub type Pipeline = Vec<Command>;

/// How pipelines are chained together.
#[derive(Debug, PartialEq, Clone)]
pub enum Connector {
    Semi,
    And,
    Or,
    Background,
}

/// An item in a command line.
#[derive(Debug, PartialEq, Clone)]
pub enum Item {
    Pipeline(Pipeline, bool), // (pipeline, negated)
    /// A compound command (group, subshell, if, while, for, case) piped into
    /// a trailing pipeline: `for i in ...; do ...; done | sort | head`.
    /// The tail is empty for a compound that `!` inverts and no pipe follows: `! { ...; }`
    CompoundPipeline {
        compound: Box<Item>,
        tail: Pipeline,
        negated: bool,
    },
    /// A compound command with redirections: `while read LINE; do ...; done < file`
    CompoundRedirect {
        item: Box<Item>,
        redirects: Vec<Redirect>,
    },
    Group(CommandLine),
    Subshell(CommandLine),
    If {
        /// (condition, body) pairs: first is `if`, rest are `elif`
        branches: Vec<(CommandLine, CommandLine)>,
        else_body: Option<CommandLine>,
    },
    While {
        condition: CommandLine,
        body: CommandLine,
    },
    Until {
        condition: CommandLine,
        body: CommandLine,
    },
    For {
        var: String,
        words: Vec<Word>,
        body: CommandLine,
    },
    Case {
        word: Word,
        arms: Vec<CaseArm>,
    },
    Function {
        name: String,
        body: CommandLine,
    },
    /// `[[ ... ]]`: its operands stay unexpanded until the evaluation reaches them.
    Conditional(Vec<CondTerm>),
}

/// One word of a `[[ ... ]]` expression.
#[derive(Debug, PartialEq, Clone)]
pub enum CondTerm {
    /// An unquoted operator: `!`, `&&`, `||`, `(`, `)`, or a test operator.
    Operator(String),
    /// An operand, expanded without splitting or globbing.
    Operand(Word),
}

/// A single arm in a case statement: patterns and body.
#[derive(Debug, PartialEq, Clone)]
pub struct CaseArm {
    pub patterns: Vec<Word>,
    pub body: CommandLine,
}

/// A sequence of items with connectors between them.
pub type CommandLine = Vec<(Item, Option<Connector>)>;

// Reserved words that terminate a command line when in command position.
const RESERVED: &[&str] = &[
    "then", "elif", "else", "fi", "do", "done", "{", "}", "esac", ";;",
];

fn is_reserved(tok: &Token) -> bool {
    matches!(tok, Token::Word(w) if RESERVED.contains(&w.as_str()))
}

/// Return the plain text of a word (for reserved word matching).
/// Only works for simple literal words.
pub fn word_to_str(word: &Word) -> Option<String> {
    let mut s = String::new();
    for part in word {
        match part {
            WordPart::Literal(t) => s.push_str(t),
            WordPart::SingleQuoted(t) => s.push_str(t),
            _ => return None,
        }
    }
    Some(s)
}

/// The line that ends a here-document. Empty where the word holds an expansion.
fn heredoc_delimiter(word: &Word) -> String {
    word.iter()
        .map(|part| match part {
            WordPart::Literal(t) | WordPart::SingleQuoted(t) => Some(t.clone()),
            WordPart::DoubleQuoted(parts) => word_to_str(parts),
            _ => None,
        })
        .collect::<Option<String>>()
        .unwrap_or_default()
}

/// Parse a full input line into a command line.
pub fn parse(input: &str) -> Result<CommandLine, String> {
    parse_with_aliases(input, &mut |_| None, &std::collections::HashMap::new())
}

/// Whether a parse error stays an error whatever input follows it.
pub(crate) fn is_definite_error(err: &str) -> bool {
    err.starts_with("unexpected ")
        || err.contains(", got '")
        || err.starts_with("expected filename after ")
        || err == "expected command before '|'"
        || err == "empty group"
        || err == "Opened parentheses without closing"
        || err == "nesting too deep"
}

/// Parse with a line reader for here-documents.
/// `read_line` is called with the delimiter and should return the next line, or None on EOF.
pub fn parse_with_reader(
    input: &str,
    read_line: &mut dyn FnMut(&str) -> Option<String>,
) -> Result<CommandLine, String> {
    parse_with_aliases(input, read_line, &std::collections::HashMap::new())
}

/// Parse with alias expansion and a line reader for here-documents.
pub fn parse_with_aliases(
    input: &str,
    read_line: &mut dyn FnMut(&str) -> Option<String>,
    aliases: &std::collections::HashMap<String, String>,
) -> Result<CommandLine, String> {
    parse_source(input, read_line, aliases, false)
}

/// Parse a source statement with `more_input` indicating whether another physical line is available.
pub(crate) fn parse_source(
    input: &str,
    read_line: &mut dyn FnMut(&str) -> Option<String>,
    aliases: &std::collections::HashMap<String, String>,
    more_input: bool,
) -> Result<CommandLine, String> {
    let (mut tokens, body_lines) = tokenize_source(input, more_input)?;
    if tokens.is_empty() {
        return Ok(vec![]);
    }
    if !aliases.is_empty() {
        expand_aliases(&mut tokens, aliases);
    }
    let (mut cl, rest) = parse_command_line(&tokens, &[])?;
    if let Some(tok) = rest.first() {
        return Err(format!("unexpected token: {}", tok_name(tok)));
    }
    // Resolve pending here-doc bodies: first from the body lines the input
    // itself held, then from the lines after it.
    let mut body_lines = body_lines.into_iter();
    resolve_heredocs(&mut cl, &mut |delim| {
        body_lines.next().or_else(|| read_line(delim))
    })?;
    Ok(cl)
}

/// Expand aliases in command position within the token stream.
/// POSIX rules: aliases expand only in command position (first word of a simple command).
/// If an alias value ends with a space, the next word is also checked for alias expansion.
fn expand_aliases(tokens: &mut Vec<Token>, aliases: &std::collections::HashMap<String, String>) {
    let mut i = 0;
    let mut cmd_pos = true;

    while i < tokens.len() {
        // No alias expands inside `[[ ... ]]`.
        if cmd_pos && tokens[i] == Token::Word("[[".into()) {
            i += tokens[i..]
                .iter()
                .position(|tok| *tok == Token::Word("]]".into()))
                .map_or(tokens.len() - i, |close| close + 1);
            cmd_pos = false;
            continue;
        }
        if cmd_pos {
            let mut seen = std::collections::HashSet::new();
            let mut trail_space = false;
            let before_len = tokens.len();
            // Repeatedly expand the token at position i until no more alias matches
            loop {
                if i >= tokens.len() {
                    break;
                }
                if let Token::Word(ref name) = tokens[i]
                    && !is_reserved(&tokens[i])
                    && !seen.contains(name.as_str())
                    && let Some(val) = aliases.get(name.as_str())
                {
                    trail_space = val.ends_with(' ') || val.ends_with('\t');
                    seen.insert(name.clone());
                    if let Ok(mut expanded) = tokenize(val, false) {
                        tokens.remove(i);
                        for (j, tok) in expanded.drain(..).enumerate() {
                            tokens.insert(i + j, tok);
                        }
                        continue; // re-check position i
                    }
                }
                break;
            }
            if !seen.is_empty() {
                let expanded_count = tokens.len().saturating_sub(before_len - 1);
                i += expanded_count;
                cmd_pos = trail_space;
                continue;
            }
        }

        cmd_pos = matches!(
            &tokens[i],
            Token::Semi | Token::And | Token::Or | Token::Pipe | Token::Amp | Token::LParen
        ) || matches!(&tokens[i], Token::Word(w) if matches!(w.as_str(),
            "if" | "then" | "else" | "elif" | "while" | "until" | "do" | "{" | "!"
        ));
        i += 1;
    }
}

/// Whether an unquoted word inside `[[` is an operator rather than an operand.
fn is_conditional_operator(word: &str) -> bool {
    matches!(word, "!" | "==" | "=" | "!=" | "=~" | "-v") || crate::builtins::is_test_operator(word)
}

/// Parse the words of `[[ ... ]]` after the opening `[[`, through the closing `]]`.
fn parse_conditional(tokens: &[Token]) -> Result<(Item, &[Token]), String> {
    let mut terms: Vec<CondTerm> = Vec::new();
    let mut i = 0;
    loop {
        let Some(tok) = tokens.get(i) else {
            return Err("syntax error: expected `]]`".into());
        };
        i += 1;
        if *tok == Token::Word("]]".into()) {
            break;
        }
        // The pattern of `=~` runs to `]]`, whatever it holds.
        if matches!(terms.last(), Some(CondTerm::Operator(op)) if op == "=~") {
            let mut text = String::new();
            let mut j = i - 1;
            while let Some(t) = tokens.get(j)
                && *t != Token::Word("]]".into())
            {
                text.push_str(&match t {
                    Token::Word(w) => w.clone(),
                    Token::WordParts(w) => word_to_str(w).unwrap_or_default(),
                    other => tok_name(other).to_string(),
                });
                j += 1;
            }
            terms.push(CondTerm::Operand(vec![WordPart::SingleQuoted(text)]));
            i = j;
            continue;
        }
        let term = match tok {
            Token::And => CondTerm::Operator("&&".into()),
            Token::Or => CondTerm::Operator("||".into()),
            Token::LParen => CondTerm::Operator("(".into()),
            Token::RParen => CondTerm::Operator(")".into()),
            Token::RedirectIn => CondTerm::Operator("<".into()),
            Token::RedirectOut => CondTerm::Operator(">".into()),
            Token::Word(w) if is_conditional_operator(w) => CondTerm::Operator(w.clone()),
            Token::Word(_) | Token::WordParts(_) => CondTerm::Operand(tok_to_word(tok)),
            other => {
                return Err(format!("unexpected '{}' in `[[`", tok_name(other)));
            }
        };
        terms.push(term);
    }
    if terms.is_empty() {
        return Err("unexpected ']]': `[[` needs an expression".into());
    }
    Ok((Item::Conditional(terms), &tokens[i..]))
}

/// Walk the AST and fill in here-doc bodies by reading lines from the reader.
fn resolve_heredocs(
    cl: &mut CommandLine,
    read_line: &mut dyn FnMut(&str) -> Option<String>,
) -> Result<(), String> {
    for (item, _) in cl.iter_mut() {
        match item {
            Item::Pipeline(pipeline, _) => {
                for cmd in pipeline.iter_mut() {
                    for redir in &mut cmd.redirects {
                        if let Redirect::HereDoc(_, delim, body, strip, _) = redir {
                            *body = read_heredoc_body(delim, *strip, read_line)?;
                        }
                    }
                }
            }
            Item::Subshell(inner) if is_compound_stage(inner) => {
                resolve_compound_stage_heredocs(inner, read_line)?;
            }
            Item::Group(inner) | Item::Subshell(inner) => resolve_heredocs(inner, read_line)?,
            Item::If {
                branches,
                else_body,
            } => {
                for (cond, body) in branches {
                    resolve_heredocs(cond, read_line)?;
                    resolve_heredocs(body, read_line)?;
                }
                if let Some(eb) = else_body {
                    resolve_heredocs(eb, read_line)?;
                }
            }
            Item::While { condition, body } | Item::Until { condition, body } => {
                resolve_heredocs(condition, read_line)?;
                resolve_heredocs(body, read_line)?;
            }
            Item::For { body, .. } => resolve_heredocs(body, read_line)?,
            Item::Case { arms, .. } => {
                for arm in arms {
                    resolve_heredocs(&mut arm.body, read_line)?;
                }
            }
            Item::Function { body, .. } => resolve_heredocs(body, read_line)?,
            Item::Conditional(_) => {}
            Item::CompoundPipeline { compound, tail, .. } => {
                let mut inner_cl = vec![(*compound.clone(), None)];
                resolve_heredocs(&mut inner_cl, read_line)?;
                **compound = inner_cl.into_iter().next().unwrap().0;
                for cmd in tail.iter_mut() {
                    for redir in &mut cmd.redirects {
                        if let Redirect::HereDoc(_, delim, body, strip, _) = redir {
                            *body = read_heredoc_body(delim, *strip, read_line)?;
                        }
                    }
                }
            }
            Item::CompoundRedirect { item, redirects } => {
                let mut inner_cl = vec![(*item.clone(), None)];
                resolve_heredocs(&mut inner_cl, read_line)?;
                **item = inner_cl.into_iter().next().unwrap().0;
                for redir in redirects.iter_mut() {
                    if let Redirect::HereDoc(_, delim, body, strip, _) = redir {
                        *body = read_heredoc_body(delim, *strip, read_line)?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn read_heredoc_body(
    delim: &str,
    strip: bool,
    read_line: &mut dyn FnMut(&str) -> Option<String>,
) -> Result<String, String> {
    let mut body = String::new();
    while let Some(line) = read_line(delim) {
        let check = if strip {
            line.trim_start_matches('\t')
        } else {
            &line
        };
        if check.trim_end_matches('\n').trim_end_matches('\r') == delim {
            break;
        }
        if strip {
            body.push_str(check);
        } else {
            body.push_str(&line);
        }
        body.push('\n');
    }
    Ok(body)
}

#[derive(Debug, PartialEq, Clone)]
enum Token {
    Word(String),    // plain text for matching reserved words / operators
    WordParts(Word), // rich word with quoting/expansion info
    /// An unquoted single digit written directly before `<` or `>` (`2>`):
    /// the fd of the redirect token that follows.
    IoNumber(u32),
    Pipe,
    Semi,
    DoubleSemi, // ;;
    And,
    Or,
    /// `>` or `N>` (fd stored in Redirect during build_pipeline)
    RedirectOut,
    /// `>>` or `N>>`
    RedirectAppend,
    /// `<` or `N<`
    RedirectIn,
    /// `<<`
    HereDoc,
    /// `<<-`
    HereDocStrip,
    /// `>|` or `N>|`
    RedirectClobber,
    /// `<>` or `N<>`
    RedirectReadWrite,
    /// `>&` or `N>&`
    DupOut,
    /// `<&` or `N<&`
    DupIn,
    /// `&>`
    AmpOut,
    /// `&>>`
    AmpAppend,
    LParen,
    RParen,
    Amp,
}

fn tok_name(tok: &Token) -> &str {
    match tok {
        Token::Word(w) => w,
        Token::WordParts(_) => "<word>",
        Token::IoNumber(fd) => &"0123456789"[*fd as usize..*fd as usize + 1],
        Token::Pipe => "|",
        Token::Semi => ";",
        Token::DoubleSemi => ";;",
        Token::And => "&&",
        Token::Or => "||",
        Token::RedirectOut => ">",
        Token::RedirectAppend => ">>",
        Token::RedirectIn => "<",
        Token::HereDoc => "<<",
        Token::HereDocStrip => "<<-",
        Token::RedirectClobber => ">|",
        Token::RedirectReadWrite => "<>",
        Token::DupOut => ">&",
        Token::DupIn => "<&",
        Token::AmpOut => "&>",
        Token::AmpAppend => "&>>",
        Token::LParen => "(",
        Token::RParen => ")",
        Token::Amp => "&",
    }
}

/// The characters of a script that are not read yet.
#[derive(Clone)]
pub(crate) struct Input<'a> {
    rest: &'a str,
    /// First character of `rest`
    first: Option<char>,
}

impl<'a> Input<'a> {
    pub(crate) fn new(rest: &'a str) -> Self {
        let first = rest.chars().next();
        Self { rest, first }
    }

    pub(crate) fn peek(&self) -> Option<&char> {
        self.first.as_ref()
    }
}

impl Iterator for Input<'_> {
    type Item = char;

    fn next(&mut self) -> Option<char> {
        let read = self.first?;
        *self = Self::new(&self.rest[read.len_utf8()..]);
        Some(read)
    }
}

/// Collect a $VAR or ${VAR} name from the char stream. Returns the var name.
fn collect_var(chars: &mut Input) -> Result<Option<WordPart>, String> {
    if chars.peek() == Some(&'{') {
        chars.next();
        // ${#var} — length
        if chars.peek() == Some(&'#') {
            let mut lookahead = chars.clone();
            lookahead.next(); // skip #
            // If next is } or alphanumeric/_, it's ${#var}
            if let Some(&ch) = lookahead.peek() {
                if ch == '}' {
                    // ${#} — number of positional params
                    chars.next(); // skip #
                    chars.next(); // skip }
                    return Ok(Some(WordPart::Var("#".into())));
                }
                if ch.is_ascii_alphanumeric() || ch == '_' || "?$!@*".contains(ch) {
                    chars.next(); // skip #
                    let name = collect_var_name(chars);
                    if chars.peek() == Some(&'}') {
                        chars.next();
                    }
                    return Ok(Some(WordPart::VarOp(name, "len".into(), vec![], false)));
                }
            }
        }
        let name = collect_var_name(chars);
        // Check for operator
        match chars.peek() {
            Some(&'}') => {
                chars.next();
                Ok(Some(WordPart::Var(name)))
            }
            Some(&':') => {
                chars.next();
                match chars.peek() {
                    Some(&'-') | Some(&'=') | Some(&'?') | Some(&'+') => {
                        let op = chars.next().unwrap().to_string();
                        let word = collect_brace_word(chars)?;
                        Ok(Some(WordPart::VarOp(name, op, word, true)))
                    }
                    _ => {
                        let word = collect_brace_word(chars)?;
                        Ok(Some(WordPart::VarOp(name, ":".into(), word, false)))
                    }
                }
            }
            Some(&'/') => {
                chars.next();
                let mut op = "/".to_string();
                if let Some(&ch @ ('/' | '#' | '%')) = chars.peek() {
                    op.push(ch);
                    chars.next();
                }
                let (pattern, has_replacement) = collect_brace_word_until(chars, true)?;
                let mut word = vec![WordPart::DoubleQuoted(pattern)];
                if has_replacement {
                    word.push(WordPart::DoubleQuoted(collect_brace_word(chars)?));
                }
                Ok(Some(WordPart::VarOp(name, op, word, false)))
            }
            Some(&ch @ ('^' | ',')) => {
                chars.next();
                let mut op = ch.to_string();
                if chars.peek() == Some(&ch) {
                    op.push(ch);
                    chars.next();
                }
                let word = collect_brace_word(chars)?;
                Ok(Some(WordPart::VarOp(name, op, word, false)))
            }
            Some(&'-') | Some(&'=') | Some(&'?') | Some(&'+') => {
                let op = chars.next().unwrap().to_string();
                let word = collect_brace_word(chars)?;
                Ok(Some(WordPart::VarOp(name, op, word, false)))
            }
            Some(&'%') => {
                chars.next();
                let op = if chars.peek() == Some(&'%') {
                    chars.next();
                    "%%"
                } else {
                    "%"
                }
                .to_string();
                let word = collect_brace_word(chars)?;
                Ok(Some(WordPart::VarOp(name, op, word, false)))
            }
            Some(&'#') => {
                chars.next();
                let op = if chars.peek() == Some(&'#') {
                    chars.next();
                    "##"
                } else {
                    "#"
                }
                .to_string();
                let word = collect_brace_word(chars)?;
                Ok(Some(WordPart::VarOp(name, op, word, false)))
            }
            // `${10}`: only one digit is read as the name, so keep the old behaviour here.
            Some(ch) if ch.is_ascii_digit() && name.bytes().all(|b| b.is_ascii_digit()) => {
                while chars.next().is_some_and(|ch| ch != '}') {}
                Ok(Some(WordPart::Var(name)))
            }
            _ => {
                let mut rest = String::new();
                for ch in chars.by_ref() {
                    if ch == '}' {
                        break;
                    }
                    rest.push(ch);
                }
                let word = vec![WordPart::Literal(rest)];
                Ok(Some(WordPart::VarOp(name, "bad".into(), word, false)))
            }
        }
    } else {
        // Special single-char variables: $?, $$, $!, $#, $-, $0-$9
        if let Some(&ch) = chars.peek()
            && "?$!#-0123456789@*".contains(ch)
        {
            chars.next();
            return Ok(Some(WordPart::Var(ch.to_string())));
        }
        let mut name = String::new();
        while let Some(&ch) = chars.peek() {
            if ch.is_ascii_alphanumeric() || ch == '_' {
                name.push(ch);
                chars.next();
            } else {
                break;
            }
        }
        if name.is_empty() {
            Ok(None)
        } else {
            Ok(Some(WordPart::Var(name)))
        }
    }
}

/// Collect just the variable name part inside ${...}.
fn collect_var_name(chars: &mut Input) -> String {
    // Special single-char variables
    if let Some(&ch) = chars.peek() {
        if "?$!#-@*".contains(ch) {
            chars.next();
            return ch.to_string();
        }
        if ch.is_ascii_digit() {
            let mut digits = String::new();
            while let Some(&d) = chars.peek().filter(|d| d.is_ascii_digit()) {
                digits.push(d);
                chars.next();
            }
            return digits;
        }
    }
    let mut name = String::new();
    while let Some(&ch) = chars.peek() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            name.push(ch);
            chars.next();
        } else {
            break;
        }
    }
    if !name.is_empty() && chars.peek() == Some(&'[') {
        let mut lookahead = chars.clone();
        let mut subscript = String::new();
        for ch in lookahead.by_ref() {
            subscript.push(ch);
            if ch == ']' {
                break;
            }
        }
        if subscript.ends_with(']') {
            name.push_str(&subscript);
            *chars = lookahead;
        }
    }
    name
}

/// Whether `ch` is a pattern character, which a backslash quotes so that it matches only itself.
fn is_wildcard(ch: char) -> bool {
    matches!(ch, '*' | '?' | '[')
}

/// Collect the word inside ${var op WORD} up to the closing `}`.
/// Handles nested ${...}, quotes, and escapes.
fn collect_brace_word(chars: &mut Input) -> Result<Vec<WordPart>, String> {
    collect_brace_word_until(chars, false).map(|(parts, _)| parts)
}

/// Like [`collect_brace_word`], but with `at_slash` it also stops at (and consumes) an
/// unquoted `/`, returning whether it did.
fn collect_brace_word_until(
    chars: &mut Input,
    at_slash: bool,
) -> Result<(Vec<WordPart>, bool), String> {
    let mut parts = Vec::new();
    let mut lit = String::new();
    let mut depth = 1; // we're inside one ${
    let mut slash = false;
    while let Some(&ch) = chars.peek() {
        if at_slash && ch == '/' {
            chars.next();
            slash = true;
            break;
        } else if ch == '}' {
            depth -= 1;
            if depth == 0 {
                chars.next();
                break;
            }
            lit.push(ch);
            chars.next();
        } else if ch == '$' {
            chars.next();
            match collect_dollar(chars)? {
                Some(part) => {
                    if !lit.is_empty() {
                        parts.push(WordPart::Literal(std::mem::take(&mut lit)));
                    }
                    if matches!(&part, WordPart::VarOp(..)) {
                        depth += 0;
                    } // nested ${ already consumed }
                    parts.push(part);
                }
                None => lit.push('$'),
            }
        } else if ch == '\\' {
            chars.next();
            match chars.next() {
                Some(next) if is_wildcard(next) => {
                    if !lit.is_empty() {
                        parts.push(WordPart::Literal(std::mem::take(&mut lit)));
                    }
                    parts.push(WordPart::SingleQuoted(next.into()));
                }
                Some(next) => lit.push(next),
                None => {}
            }
        } else if ch == '\'' {
            chars.next();
            let mut sq = String::new();
            loop {
                match chars.next() {
                    Some('\'') => break,
                    Some(c) => sq.push(c),
                    None => return Err("unterminated single quote".into()),
                }
            }
            if !lit.is_empty() {
                parts.push(WordPart::Literal(std::mem::take(&mut lit)));
            }
            parts.push(WordPart::SingleQuoted(sq));
        } else if ch == '"' {
            chars.next();
            if !lit.is_empty() {
                parts.push(WordPart::Literal(std::mem::take(&mut lit)));
            }
            parts.push(collect_double_quoted(chars)?);
        } else if ch == '`' {
            chars.next();
            if !lit.is_empty() {
                parts.push(WordPart::Literal(std::mem::take(&mut lit)));
            }
            let mut cmd = String::new();
            loop {
                match chars.next() {
                    Some('`') => break,
                    Some(c) => cmd.push(c),
                    None => return Err("unterminated backtick".into()),
                }
            }
            parts.push(WordPart::Backtick(cmd));
        } else {
            lit.push(ch);
            chars.next();
        }
    }
    if !lit.is_empty() {
        parts.push(WordPart::Literal(lit));
    }
    Ok((parts, slash))
}

/// Collect the text of a $(...) command substitution. Assumes the opening `(` has been consumed.
fn collect_dollar_paren(chars: &mut Input) -> Result<String, String> {
    let text = chars.rest;
    read_tokens(chars, false, true)?;
    let command = text.len() - chars.rest.len() - 1;
    Ok(text[..command].to_string())
}

/// Collect a double-quoted region. Assumes the opening `"` has been consumed.
fn collect_double_quoted(chars: &mut Input) -> Result<WordPart, String> {
    let mut dq_parts: Vec<WordPart> = Vec::new();
    let mut dq_lit = String::new();
    loop {
        match chars.next() {
            Some('"') => break,
            Some('\\') => match chars.next() {
                Some(c @ ('$' | '`' | '"' | '\\')) => dq_lit.push(c),
                Some('\n') => {} // line continuation
                Some(c) => {
                    dq_lit.push('\\');
                    dq_lit.push(c);
                }
                None => return Err("unterminated escape".into()),
            },
            Some('$') => match collect_dollar(chars)? {
                Some(part) => {
                    if !dq_lit.is_empty() {
                        dq_parts.push(WordPart::Literal(std::mem::take(&mut dq_lit)));
                    }
                    dq_parts.push(part);
                }
                None => dq_lit.push('$'),
            },
            Some('`') => {
                if !dq_lit.is_empty() {
                    dq_parts.push(WordPart::Literal(std::mem::take(&mut dq_lit)));
                }
                let mut cmd = String::new();
                loop {
                    match chars.next() {
                        Some('`') => break,
                        Some(c) => cmd.push(c),
                        None => return Err("unterminated backtick".into()),
                    }
                }
                dq_parts.push(WordPart::Backtick(cmd));
            }
            Some(c) => dq_lit.push(c),
            None => return Err("unterminated double quote".into()),
        }
    }
    if !dq_lit.is_empty() {
        dq_parts.push(WordPart::Literal(dq_lit));
    }
    Ok(WordPart::DoubleQuoted(dq_parts))
}

/// Collect a $VAR, ${VAR}, ${VAR op WORD}, or $(cmd) from the char stream.
/// Returns a WordPart or None (bare $).
pub(crate) fn collect_dollar(chars: &mut Input) -> Result<Option<WordPart>, String> {
    let _level = NestingGuard::enter()?;
    if chars.peek() == Some(&'(') {
        chars.next();
        if chars.peek() == Some(&'(') {
            // $((expr)) — arithmetic expansion
            chars.next();
            let mut expr = String::new();
            let mut depth = 0;
            loop {
                match chars.next() {
                    Some('(') => {
                        depth += 1;
                        expr.push('(');
                    }
                    Some(')') if depth > 0 => {
                        depth -= 1;
                        expr.push(')');
                    }
                    Some(')') => {
                        // expect second closing )
                        match chars.next() {
                            Some(')') => break,
                            _ => return Err("expected '))'".into()),
                        }
                    }
                    Some(c) => expr.push(c),
                    None => return Err("unterminated $(())".into()),
                }
            }
            Ok(Some(WordPart::Arith(expr)))
        } else {
            let cmd = collect_dollar_paren(chars)?;
            Ok(Some(WordPart::DollarParen(cmd)))
        }
    } else {
        collect_var(chars)
    }
}

/// `collect_dollar` for a caller outside the crate, whose stream can't say what is left.
pub fn collect_dollar_pub(
    chars: &mut std::iter::Peekable<std::str::Chars>,
) -> Result<Option<WordPart>, String> {
    let text: String = chars.clone().collect();
    let mut input = Input::new(&text);
    let part = collect_dollar(&mut input);
    let read = &text[..text.len() - input.rest.len()];
    chars.by_ref().take(read.chars().count()).for_each(drop);
    part
}

/// The words that a command, or after `in` a pattern or a list, follows on the same or a later line.
const KEYWORDS: &[&str] = &[
    "if", "then", "else", "elif", "while", "until", "do", "in", "{", "!",
];

/// The words that end a compound command. Another one can follow, as in `fi fi`.
const CLOSERS: &[&str] = &["fi", "done", "}", "esac"];

/// A construct that a `)` belongs to.
#[derive(Clone, Copy, PartialEq)]
enum Open {
    Paren,
    /// A `case`, before its `in`.
    CaseWord,
    /// A `case`, where a pattern or `esac` is next.
    CasePattern,
    /// A `case`, in the commands after a pattern.
    CaseArm,
}

/// Tracks what the tokenizer is inside of.
#[derive(Default)]
struct Tracker {
    seen: usize,
    after_command: bool,
    /// Whether the last token is a keyword such as `then`, which a command or a pattern follows.
    after_keyword: bool,
    /// The tokens of a `for` or `function` so far. Its third may be a keyword.
    header: usize,
    /// Whether it is between a command-position `[[` and its `]]`.
    in_conditional: bool,
    /// What is open, innermost last.
    open: Vec<Open>,
}

impl Tracker {
    fn observe(&mut self, tokens: &[Token]) {
        for (i, tok) in tokens.iter().enumerate().skip(self.seen) {
            let command_start = !self.after_command;
            self.seen += 1;
            if self.in_conditional {
                if *tok == Token::Word("]]".into()) {
                    self.in_conditional = false;
                }
                continue;
            }
            let is_word = |word: &str| matches!(tok, Token::Word(w) if w == word);
            match self.open.last_mut() {
                // The words up to the `)` are no commands, also when one is `case`
                Some(open @ (Open::CaseWord | Open::CasePattern)) => {
                    let in_list = matches!(tokens[i - 1], Token::LParen | Token::Pipe);
                    self.after_keyword = *open == Open::CaseWord && is_word("in");
                    match *open {
                        Open::CaseWord if is_word("in") => *open = Open::CasePattern,
                        Open::CasePattern if *tok == Token::RParen => *open = Open::CaseArm,
                        Open::CasePattern if is_word("esac") && !in_list => {
                            self.open.pop();
                        }
                        _ => {}
                    }
                    self.after_command = *tok != Token::RParen && !is_word("esac");
                    continue;
                }
                Some(open @ Open::CaseArm) if *tok == Token::DoubleSemi => {
                    *open = Open::CasePattern;
                }
                Some(Open::CaseArm) if command_start && is_word("esac") => {
                    self.open.pop();
                }
                Some(Open::Paren) if *tok == Token::RParen => {
                    self.open.pop();
                }
                _ if *tok == Token::LParen => self.open.push(Open::Paren),
                _ if command_start && is_word("case") => self.open.push(Open::CaseWord),
                _ => {}
            }
            let is_third = self.header == 2;
            self.header = match self.header {
                _ if command_start && (is_word("for") || is_word("function")) => 1,
                1 => 2,
                _ => 0,
            };
            self.after_keyword = (command_start || is_third)
                && matches!(tok, Token::Word(w) if KEYWORDS.contains(&w.as_str()));
            self.in_conditional = command_start && is_word("[[");
            let closes =
                command_start && matches!(tok, Token::Word(w) if CLOSERS.contains(&w.as_str()));
            // A list follows `in`, not a command
            self.after_command = (!self.after_keyword || is_word("in"))
                && !closes
                && !matches!(
                    tok,
                    Token::Semi
                        | Token::DoubleSemi
                        | Token::And
                        | Token::Or
                        | Token::Pipe
                        | Token::Amp
                        | Token::LParen
                        | Token::RParen
                );
        }
    }
}

/// Tokenize shell input, treating a final unquoted backslash as incomplete when `more_input` is true.
fn tokenize(input: &str, more_input: bool) -> Result<Vec<Token>, String> {
    tokenize_source(input, more_input).map(|(tokens, _)| tokens)
}

/// The here-docs (delimiter, strip tabs) redirected in `tokens`, in order.
fn pending_heredocs(tokens: &[Token]) -> Vec<(String, bool)> {
    tokens
        .windows(2)
        .filter_map(|pair| match &pair[0] {
            Token::HereDoc | Token::HereDocStrip if is_word_token(&pair[1]) => Some((
                heredoc_delimiter(&tok_to_word(&pair[1])),
                pair[0] == Token::HereDocStrip,
            )),
            _ => None,
        })
        .collect()
}

/// [`tokenize`], also returning the here-doc body lines that follow a newline
/// inside `input`: they are set aside, delimiters included, rather than tokenized.
fn tokenize_source(input: &str, more_input: bool) -> Result<(Vec<Token>, Vec<String>), String> {
    read_tokens(&mut Input::new(input), more_input, false)
}

/// Read tokens to the end of `chars`, or in a `$(...)` to the `)` that closes it.
fn read_tokens(
    chars: &mut Input,
    more_input: bool,
    in_substitution: bool,
) -> Result<(Vec<Token>, Vec<String>), String> {
    let mut tokens = Vec::new();
    let mut tracker = Tracker::default();
    let mut body_lines = Vec::new();
    let mut line_start = 0;

    while let Some(&c) = chars.peek() {
        tracker.observe(&tokens);
        match c {
            ')' if in_substitution && tracker.open.is_empty() && !tracker.in_conditional => {
                chars.next();
                return Ok((tokens, body_lines));
            }
            '\n' if tracker.in_conditional => {
                chars.next();
            }
            '#' => {
                // comment — skip rest of line
                while let Some(&c) = chars.peek() {
                    if c == '\n' {
                        break;
                    }
                    chars.next();
                }
            }
            '\n' => {
                chars.next();
                // A here-doc body starts on the line after the newline that ends its redirect.
                for (delim, strip) in pending_heredocs(&tokens[line_start..]) {
                    let mut closed = false;
                    while chars.peek().is_some() {
                        let before_line = chars.clone();
                        let line: String = chars.by_ref().take_while(|&c| c != '\n').collect();
                        let check = if strip {
                            line.trim_start_matches('\t')
                        } else {
                            &line
                        };
                        closed = check.trim_end_matches('\r') == delim;
                        // As bash does, take the `EOF)` that ends `$(cat <<EOF ...`
                        let after_delim = check.strip_prefix(delim.as_str());
                        if in_substitution && after_delim.is_some_and(|s| s.starts_with(')')) {
                            closed = true;
                            let end = line.len() - check.len() + delim.len();
                            *chars = Input::new(&before_line.rest[end..]);
                        }
                        body_lines.push(line);
                        if closed {
                            break;
                        }
                    }
                    if !closed && more_input {
                        return Err(format!("here-document `{delim}` is not closed"));
                    }
                }
                line_start = tokens.len();
                // Emit semicolon for newline as command separator
                // but collapse consecutive newlines / trailing newlines
                // and don't emit after keywords where newlines are not separators
                if !tokens.is_empty() {
                    match tokens.last() {
                        Some(Token::Semi) | Some(Token::And) | Some(Token::Or)
                        | Some(Token::Pipe) | Some(Token::Amp) => {}
                        Some(Token::DoubleSemi) => {}
                        Some(Token::LParen) => {}
                        _ if tracker.after_keyword => {}
                        _ => tokens.push(Token::Semi),
                    }
                }
            }
            ' ' | '\t' | '\r' => {
                chars.next();
            }
            '(' => {
                chars.next();
                tokens.push(Token::LParen);
            }
            ')' => {
                chars.next();
                tokens.push(Token::RParen);
            }
            '|' => {
                chars.next();
                if chars.peek() == Some(&'|') {
                    chars.next();
                    tokens.push(Token::Or);
                } else {
                    tokens.push(Token::Pipe);
                }
            }
            '&' => {
                chars.next();
                if chars.peek() == Some(&'&') {
                    chars.next();
                    tokens.push(Token::And);
                } else if chars.peek() == Some(&'>') {
                    chars.next();
                    if chars.peek() == Some(&'>') {
                        chars.next();
                        tokens.push(Token::AmpAppend);
                    } else {
                        tokens.push(Token::AmpOut);
                    }
                } else {
                    tokens.push(Token::Amp);
                }
            }
            ';' => {
                chars.next();
                if chars.peek() == Some(&';') {
                    chars.next();
                    tokens.push(Token::DoubleSemi);
                } else {
                    tokens.push(Token::Semi);
                }
            }
            '>' => {
                chars.next();
                match chars.peek() {
                    Some(&'>') => {
                        chars.next();
                        tokens.push(Token::RedirectAppend);
                    }
                    Some(&'|') => {
                        chars.next();
                        tokens.push(Token::RedirectClobber);
                    }
                    Some(&'&') => {
                        chars.next();
                        tokens.push(Token::DupOut);
                    }
                    _ => tokens.push(Token::RedirectOut),
                }
            }
            '<' => {
                chars.next();
                match chars.peek() {
                    Some(&'<') => {
                        chars.next();
                        if chars.peek() == Some(&'-') {
                            chars.next();
                            tokens.push(Token::HereDocStrip);
                        } else {
                            tokens.push(Token::HereDoc);
                        }
                    }
                    Some(&'>') => {
                        chars.next();
                        tokens.push(Token::RedirectReadWrite);
                    }
                    Some(&'&') => {
                        chars.next();
                        tokens.push(Token::DupIn);
                    }
                    _ => tokens.push(Token::RedirectIn),
                }
            }
            _ => {
                // Collect a word (may span quotes, vars, backticks)
                let mut parts: Word = Vec::new();
                let mut literal = String::new();

                // Tilde expansion: ~ at start of word
                if c == '~' {
                    chars.next();
                    let mut user = String::new();
                    while let Some(&ch) = chars.peek() {
                        if ch.is_ascii_alphanumeric()
                            || ch == '_'
                            || ch == '-'
                            || ch == '.'
                            || ch == '+'
                        {
                            user.push(ch);
                            chars.next();
                        } else {
                            break;
                        }
                    }
                    parts.push(WordPart::Tilde(user));
                }

                while let Some(&ch) = chars.peek() {
                    if ch == '(' && parts.is_empty() && is_assignment_prefix(&literal) {
                        chars.next();
                        parts.push(WordPart::Literal(std::mem::take(&mut literal)));
                        let list = collect_array_literal(chars)?;
                        parts.push(WordPart::Literal(format!("({list})")));
                        continue;
                    }
                    if " \t\n\r|;&<>()".contains(ch) {
                        break;
                    }
                    match ch {
                        '\\' => {
                            chars.next();
                            match chars.next() {
                                Some('\n') => {}
                                Some(next) if is_wildcard(next) => {
                                    if !literal.is_empty() {
                                        parts.push(WordPart::Literal(std::mem::take(&mut literal)));
                                    }
                                    parts.push(WordPart::SingleQuoted(next.into()));
                                }
                                Some(next) => literal.push(next),
                                None if more_input => {
                                    return Err("unterminated escape".into());
                                }
                                None => {}
                            }
                        }
                        '\'' => {
                            if !literal.is_empty() {
                                parts.push(WordPart::Literal(std::mem::take(&mut literal)));
                            }
                            chars.next();
                            let mut sq = String::new();
                            loop {
                                match chars.next() {
                                    Some('\'') => break,
                                    Some(c) => sq.push(c),
                                    None => return Err("unterminated single quote".into()),
                                }
                            }
                            parts.push(WordPart::SingleQuoted(sq));
                        }
                        '"' => {
                            if !literal.is_empty() {
                                parts.push(WordPart::Literal(std::mem::take(&mut literal)));
                            }
                            chars.next();
                            parts.push(collect_double_quoted(chars)?);
                        }
                        '$' => {
                            chars.next();
                            match collect_dollar(chars)? {
                                Some(part) => {
                                    if !literal.is_empty() {
                                        parts.push(WordPart::Literal(std::mem::take(&mut literal)));
                                    }
                                    parts.push(part);
                                }
                                None => literal.push('$'),
                            }
                        }
                        '`' => {
                            chars.next();
                            if !literal.is_empty() {
                                parts.push(WordPart::Literal(std::mem::take(&mut literal)));
                            }
                            let mut cmd = String::new();
                            loop {
                                match chars.next() {
                                    Some('`') => break,
                                    Some(c) => cmd.push(c),
                                    None => return Err("unterminated backtick".into()),
                                }
                            }
                            parts.push(WordPart::Backtick(cmd));
                        }
                        _ => {
                            literal.push(ch);
                            chars.next();
                        }
                    }
                }
                // POSIX IO_NUMBER: an unquoted digit delimited by `<` or `>`
                // (`2>err`). `2 > err` stays a word followed by `> err`.
                // After `>&` or `<&`, the digit is the duplication target.
                if parts.is_empty()
                    && c.is_ascii_digit()
                    && literal.len() == 1
                    && matches!(chars.peek(), Some('<' | '>'))
                    && !matches!(tokens.last(), Some(Token::DupOut | Token::DupIn))
                {
                    tokens.push(Token::IoNumber((c as u8 - b'0') as u32));
                    continue;
                }
                if !literal.is_empty() {
                    parts.push(WordPart::Literal(literal));
                }
                if parts.is_empty() {
                    continue;
                }

                // For reserved word matching, also store the plain text form.
                // Only use Token::Word for purely literal words (no quotes).
                let all_literal = parts.iter().all(|p| matches!(p, WordPart::Literal(_)))
                    && !is_array_literal(&parts);
                if all_literal {
                    let s = parts
                        .iter()
                        .map(|p| match p {
                            WordPart::Literal(s) => s.as_str(),
                            _ => "",
                        })
                        .collect::<String>();
                    tokens.push(Token::Word(s));
                } else {
                    tokens.push(Token::WordParts(parts));
                }
            }
        }
    }

    if in_substitution {
        return Err("unterminated $()".into());
    }
    Ok((tokens, body_lines))
}

/// Whether `text` is `name=`, `name+=`, or `name[index]=` — the spelling an array literal follows.
fn is_assignment_prefix(text: &str) -> bool {
    let Some(name) = text.strip_suffix('=') else {
        return false;
    };
    let name = name.strip_suffix('+').unwrap_or(name);
    let name = match name.find('[') {
        Some(open) if name.ends_with(']') => &name[..open],
        Some(_) => return false,
        None => name,
    };
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Collect the text of an array literal. Assumes the opening `(` has been consumed.
fn collect_array_literal(chars: &mut Input) -> Result<String, String> {
    let mut text = String::new();
    let mut depth = 1usize;
    let mut quote: Option<char> = None;
    loop {
        let Some(ch) = chars.next() else {
            return Err("unterminated array literal".into());
        };
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else if ch == '\\' && q == '"' {
                    text.push(ch);
                    if let Some(next) = chars.next() {
                        text.push(next);
                    }
                    continue;
                }
                text.push(ch);
            }
            None => match ch {
                '\'' | '"' => {
                    quote = Some(ch);
                    text.push(ch);
                }
                '\\' => {
                    text.push(ch);
                    if let Some(next) = chars.next() {
                        text.push(next);
                    }
                }
                '(' => {
                    depth += 1;
                    text.push(ch);
                }
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(text);
                    }
                    text.push(ch);
                }
                _ => text.push(ch),
            },
        }
    }
}

/// Get the Word representation from a token.
fn tok_to_word(tok: &Token) -> Word {
    match tok {
        Token::Word(s) => vec![WordPart::Literal(s.clone())],
        Token::WordParts(w) => w.clone(),
        _ => panic!("expected word token"),
    }
}

/// Check if token is a word (either plain or parts).
fn is_word_token(tok: &Token) -> bool {
    matches!(tok, Token::Word(_) | Token::WordParts(_))
}

/// Check if we should stop parsing at this token.
fn is_stop(tok: &Token, stop: &[&str], at_command_start: bool) -> bool {
    match tok {
        Token::RParen => stop.contains(&")"),
        Token::DoubleSemi => stop.contains(&";;"),
        Token::Word(w) if at_command_start => stop.contains(&w.as_str()),
        _ => false,
    }
}

/// If the next token after a compound command is `|`, collect the trailing
/// pipeline commands and wrap everything in a `CompoundPipeline`, or, when the
/// pipeline reaches another compound, in the subshell that
/// [`pipe_compound_into_compound`] builds. A negated compound with no pipe
/// becomes a `CompoundPipeline` with an empty tail.
fn collect_compound_pipe(
    tokens: &[Token],
    i: &mut usize,
    _pipeline_tokens: &mut Vec<&Token>,
    item: Item,
    negated: bool,
) -> Result<Item, String> {
    // Collect any redirects after the compound command (e.g. `done < file`)
    let mut redirects: Vec<Redirect> = Vec::new();
    while *i < tokens.len() {
        let fd_prefix: Option<u32> = if let Token::IoNumber(fd) = tokens[*i] {
            *i += 1;
            Some(fd)
        } else if is_redirect_token(&tokens[*i]) {
            None
        } else {
            break;
        };
        let tok = tokens[*i].clone();
        *i += 1;
        if *i >= tokens.len() || !is_word_token(&tokens[*i]) {
            return Err(format!("expected filename after '{}'", tok_name(&tok)));
        }
        let word = tok_to_word(&tokens[*i]);
        *i += 1;
        let redir = match tok {
            Token::RedirectOut => Redirect::Write(fd_prefix.unwrap_or(1), word),
            Token::RedirectAppend => Redirect::Append(fd_prefix.unwrap_or(1), word),
            Token::RedirectClobber => Redirect::Clobber(fd_prefix.unwrap_or(1), word),
            Token::RedirectIn => Redirect::Read(fd_prefix.unwrap_or(0), word),
            Token::RedirectReadWrite => Redirect::ReadWrite(fd_prefix.unwrap_or(0), word),
            Token::DupOut => Redirect::DupWrite(fd_prefix.unwrap_or(1), word),
            Token::DupIn => Redirect::DupRead(fd_prefix.unwrap_or(0), word),
            // `&>word` is `>word 2>&1`.
            Token::AmpOut | Token::AmpAppend => {
                redirects.push(if tok == Token::AmpOut {
                    Redirect::Write(1, word)
                } else {
                    Redirect::Append(1, word)
                });
                Redirect::DupWrite(2, vec![WordPart::Literal("1".into())])
            }
            Token::HereDoc | Token::HereDocStrip => {
                let delim = heredoc_delimiter(&word);
                let strip = tok == Token::HereDocStrip;
                let quoted = word
                    .iter()
                    .any(|p| matches!(p, WordPart::SingleQuoted(_) | WordPart::DoubleQuoted(_)));
                Redirect::HereDoc(fd_prefix.unwrap_or(0), delim, String::new(), strip, quoted)
            }
            _ => break,
        };
        redirects.push(redir);
    }

    let item = if !redirects.is_empty() {
        Item::CompoundRedirect {
            item: Box::new(item),
            redirects,
        }
    } else {
        item
    };

    if *i < tokens.len() && tokens[*i] == Token::Pipe {
        // Collect trailing pipeline tokens after the pipe
        *i += 1;
        let mut tail_tokens: Vec<&Token> = Vec::new();
        while *i < tokens.len() {
            match &tokens[*i] {
                Token::Semi | Token::And | Token::Or | Token::Amp => break,
                t if is_reserved(t) => break,
                t if opens_a_compound(t)
                    && (tail_tokens.is_empty() || tail_tokens.last() == Some(&&Token::Pipe)) =>
                {
                    break;
                }
                Token::LParen | Token::RParen => break,
                _ => {
                    tail_tokens.push(&tokens[*i]);
                    *i += 1;
                }
            }
        }
        // The tail reaches a compound command: `{ ...; } | [cmd |] while ...`
        if (tail_tokens.is_empty() || tail_tokens.last() == Some(&&Token::Pipe))
            && tokens.get(*i).is_some_and(opens_a_compound)
        {
            return pipe_compound_into_compound(tokens, i, tail_tokens, item, negated);
        }
        if tail_tokens.is_empty() {
            return Err("expected command after '|'".into());
        }
        let tail = build_pipeline(&tail_tokens)?;
        let inner = match item {
            Item::CompoundRedirect {
                item: inner,
                redirects,
            } => Item::CompoundRedirect {
                item: inner,
                redirects,
            },
            other => other,
        };
        Ok(Item::CompoundPipeline {
            compound: Box::new(inner),
            tail,
            negated,
        })
    } else if negated {
        // `! compound` is a compound pipeline with no tail.
        Ok(Item::CompoundPipeline {
            compound: Box::new(item),
            tail: Vec::new(),
            negated,
        })
    } else {
        Ok(item)
    }
}

/// Parse a command line, stopping at any token in `stop`.
/// Stop words match reserved words at command position, and ")" matches RParen.
/// Returns the parsed command line and remaining tokens (including the stop token).
fn parse_command_line<'a>(
    tokens: &'a [Token],
    stop: &[&str],
) -> Result<(CommandLine, &'a [Token]), String> {
    let _level = NestingGuard::enter()?;
    let mut result: CommandLine = Vec::new();
    let mut pipeline_tokens: Vec<&Token> = Vec::new();
    let mut negated = false;
    let mut i = 0;

    // Skip leading semicolons (from newlines before first command)
    while i < tokens.len() && tokens[i] == Token::Semi {
        i += 1;
    }

    while i < tokens.len() {
        let after_word = !pipeline_tokens.is_empty();
        let at_start = !after_word && result.last().is_none_or(|(_, c)| c.is_some());

        // A compound command with no separator can stand before a stop word: `fi fi`
        if is_stop(&tokens[i], stop, !after_word) {
            break;
        }

        // Pipeline negation: `! pipeline`
        if at_start && matches!(&tokens[i], Token::Word(w) if w == "!") {
            negated = !negated;
            i += 1;
            continue;
        }

        // A pipeline feeding a compound command: `cmd | while read x; do ...; done`
        if pipeline_tokens.last() == Some(&&Token::Pipe) && opens_a_compound(&tokens[i]) {
            pipeline_tokens.pop();
            let item = parse_pipeline_into_compound(tokens, &mut i, &mut pipeline_tokens, negated)?;
            negated = false;
            result.push((item, None));
            continue;
        }

        // Check for unexpected reserved words at command position
        if at_start && is_reserved(&tokens[i]) {
            // Handle { ... } group
            if matches!(&tokens[i], Token::Word(w) if w == "{") {
                let (group, rest) = parse_command_line(&tokens[i + 1..], &["}"])?;
                let rest = expect_word(rest, "}")?;
                i = tokens.len() - rest.len();
                let item = Item::Group(group);
                let item =
                    collect_compound_pipe(tokens, &mut i, &mut pipeline_tokens, item, negated)?;
                negated = false;
                result.push((item, None));
                continue;
            }
            return Err(format!("unexpected '{}'", tok_name(&tokens[i])));
        }

        match &tokens[i] {
            Token::RParen => return Err("unexpected ')'".into()),
            // Function definition: function name { body; } or function name() { body; }
            Token::Word(keyword)
                if at_start
                    && keyword == "function"
                    && matches!(tokens.get(i + 1), Some(tok @ Token::Word(_)) if !is_reserved(tok)) =>
            {
                let (item, rest) = parse_function_keyword(&tokens[i + 1..])?;
                i = tokens.len() - rest.len();
                result.push((item, None));
                continue;
            }
            // Function definition: name() { body; }
            Token::Word(name)
                if at_start
                    && i + 2 < tokens.len()
                    && tokens[i + 1] == Token::LParen
                    && tokens[i + 2] == Token::RParen =>
            {
                let fname = name.clone();
                i += 3; // skip name ( )
                let rest = expect_word(&tokens[i..], "{")?;
                let (body, rest) = parse_command_line(rest, &["}"])?;
                let rest = expect_word(rest, "}")?;
                i = tokens.len() - rest.len();
                result.push((Item::Function { name: fname, body }, None));
                continue;
            }
            Token::LParen if at_start => {
                let (group, rest) = parse_command_line(&tokens[i + 1..], &[")"])?;
                let rest = expect_rparen(rest)?;
                if group.is_empty() {
                    return Err("empty group".into());
                }
                i = tokens.len() - rest.len();
                let item = Item::Subshell(group);
                let item =
                    collect_compound_pipe(tokens, &mut i, &mut pipeline_tokens, item, negated)?;
                negated = false;
                result.push((item, None));
                continue;
            }
            Token::Word(w) if w == "[[" && at_start => {
                let (item, rest) = parse_conditional(&tokens[i + 1..])?;
                i = tokens.len() - rest.len();
                let item =
                    collect_compound_pipe(tokens, &mut i, &mut pipeline_tokens, item, negated)?;
                negated = false;
                result.push((item, None));
                continue;
            }
            Token::Word(w) if w == "if" && at_start => {
                let (item, rest) = parse_if(&tokens[i + 1..])?;
                i = tokens.len() - rest.len();
                let item =
                    collect_compound_pipe(tokens, &mut i, &mut pipeline_tokens, item, negated)?;
                negated = false;
                result.push((item, None));
                continue;
            }
            Token::Word(w) if (w == "while" || w == "until") && at_start => {
                let is_until = w == "until";
                let (item, rest) = parse_while_until(&tokens[i + 1..], is_until)?;
                i = tokens.len() - rest.len();
                let item =
                    collect_compound_pipe(tokens, &mut i, &mut pipeline_tokens, item, negated)?;
                negated = false;
                result.push((item, None));
                continue;
            }
            Token::Word(w) if w == "for" && at_start => {
                let (item, rest) = parse_for(&tokens[i + 1..])?;
                i = tokens.len() - rest.len();
                let item =
                    collect_compound_pipe(tokens, &mut i, &mut pipeline_tokens, item, negated)?;
                negated = false;
                result.push((item, None));
                continue;
            }
            Token::Word(w) if w == "case" && at_start => {
                let (item, rest) = parse_case(&tokens[i + 1..])?;
                i = tokens.len() - rest.len();
                let item =
                    collect_compound_pipe(tokens, &mut i, &mut pipeline_tokens, item, negated)?;
                negated = false;
                result.push((item, None));
                continue;
            }
            Token::Semi | Token::And | Token::Or | Token::Amp => {
                let connector = match &tokens[i] {
                    Token::Semi => Connector::Semi,
                    Token::And => Connector::And,
                    Token::Or => Connector::Or,
                    Token::Amp => Connector::Background,
                    _ => unreachable!(),
                };
                if !pipeline_tokens.is_empty() {
                    result.push((
                        Item::Pipeline(build_pipeline(&pipeline_tokens)?, negated),
                        Some(connector),
                    ));
                    pipeline_tokens.clear();
                    negated = false;
                } else if let Some(last) = result.last_mut() {
                    last.1 = Some(connector);
                } else if connector != Connector::Semi {
                    return Err("unexpected operator".into());
                }
                // Skip consecutive semicolons (from blank lines)
                while i + 1 < tokens.len() && tokens[i + 1] == Token::Semi {
                    i += 1;
                }
            }
            Token::DoubleSemi => return Err("unexpected ';;'".into()),
            Token::LParen => return Err("Opened parentheses without closing".into()),
            _ => {
                pipeline_tokens.push(&tokens[i]);
            }
        }
        i += 1;
    }

    if !pipeline_tokens.is_empty() {
        result.push((
            Item::Pipeline(build_pipeline(&pipeline_tokens)?, negated),
            None,
        ));
    }

    Ok((result, &tokens[i..]))
}

/// Parse `name { body; }` or `name() { body; }` after the `function` keyword.
fn parse_function_keyword(tokens: &[Token]) -> Result<(Item, &[Token]), String> {
    let Some(Token::Word(name)) = tokens.first() else {
        return Err("expected function name".into());
    };
    let mut rest = &tokens[1..];
    if rest.first() == Some(&Token::LParen) && rest.get(1) == Some(&Token::RParen) {
        rest = &rest[2..];
    }
    let rest = expect_word(rest, "{")?;
    let (body, rest) = parse_command_line(rest, &["}"])?;
    let rest = expect_word(rest, "}")?;
    let item = Item::Function {
        name: name.clone(),
        body,
    };
    Ok((item, rest))
}

/// The function that stands for a compound command piped from a pipeline.
pub(crate) const COMPOUND_STAGE: &str = "_strands_compound";

/// The word that calls [`COMPOUND_STAGE`], split in two so that no script can write it.
fn compound_stage_word() -> Word {
    vec![
        WordPart::Literal(String::new()),
        WordPart::Literal(COMPOUND_STAGE.into()),
    ]
}

/// Whether `cmd` is the call to [`COMPOUND_STAGE`] that the parser built, not one a script wrote.
pub(crate) fn is_compound_stage_call(cmd: &Command) -> bool {
    cmd.args.first() == Some(&compound_stage_word())
}

/// Parse `head | compound [redirects] [| tail]`, with the compound at `tokens[*i]`.
///
/// The compound becomes the body of a function that the pipeline calls as one stage, in a subshell.
fn parse_pipeline_into_compound<'a>(
    tokens: &'a [Token],
    i: &mut usize,
    pipeline_tokens: &mut Vec<&'a Token>,
    negated: bool,
) -> Result<Item, String> {
    let mut stages = build_pipeline(pipeline_tokens)?;
    pipeline_tokens.clear();
    let (compound, rest) = parse_compound(&tokens[*i..])?;
    *i = tokens.len() - rest.len();
    let (compound, tail) = match collect_compound_pipe(tokens, i, pipeline_tokens, compound, false)?
    {
        Item::CompoundPipeline { compound, tail, .. } => (*compound, tail),
        compound => (compound, Vec::new()),
    };
    let (compound, redirects) = match compound {
        Item::CompoundRedirect { item, redirects } => (*item, redirects),
        compound => (compound, Vec::new()),
    };
    let body = match compound {
        Item::Group(body) | Item::Subshell(body) => body,
        compound => vec![(compound, None)],
    };
    stages.push(Command {
        env: Vec::new(),
        args: vec![
            compound_stage_word(),
            vec![WordPart::DoubleQuoted(vec![WordPart::Var("@".into())])],
        ],
        redirects,
    });
    stages.extend(tail);
    let item = Item::Subshell(vec![
        (
            Item::Function {
                name: COMPOUND_STAGE.into(),
                body,
            },
            Some(Connector::Semi),
        ),
        (Item::Pipeline(stages, false), None),
    ]);
    if !negated {
        return Ok(item);
    }
    Ok(Item::CompoundPipeline {
        compound: Box::new(item),
        tail: Vec::new(),
        negated,
    })
}

/// Parse the rest of `compound | [cmd |] compound2 ...`, with `compound2` at `tokens[*i]`
/// and `tail_tokens` holding `cmd |`.
///
/// Everything after the first `|` becomes the body of a function, called as the tail of
/// a [`Item::CompoundPipeline`] in a subshell.
fn pipe_compound_into_compound<'a>(
    tokens: &'a [Token],
    i: &mut usize,
    mut tail_tokens: Vec<&'a Token>,
    compound: Item,
    negated: bool,
) -> Result<Item, String> {
    let _level = NestingGuard::enter()?;
    let rest = if tail_tokens.pop().is_some() {
        parse_pipeline_into_compound(tokens, i, &mut tail_tokens, false)?
    } else {
        let (next, rest) = parse_compound(&tokens[*i..])?;
        *i = tokens.len() - rest.len();
        collect_compound_pipe(tokens, i, &mut tail_tokens, next, false)?
    };
    let call = Command {
        env: Vec::new(),
        args: vec![
            compound_stage_word(),
            vec![WordPart::DoubleQuoted(vec![WordPart::Var("@".into())])],
        ],
        redirects: Vec::new(),
    };
    let item = Item::Subshell(vec![
        (
            Item::Function {
                name: COMPOUND_STAGE.into(),
                body: vec![(rest, None)],
            },
            Some(Connector::Semi),
        ),
        (
            Item::CompoundPipeline {
                compound: Box::new(compound),
                tail: vec![call],
                negated: false,
            },
            None,
        ),
    ]);
    if !negated {
        return Ok(item);
    }
    // The negation goes outside the subshell, where `set -e` sees it.
    Ok(Item::CompoundPipeline {
        compound: Box::new(item),
        tail: Vec::new(),
        negated,
    })
}

/// Whether `cl` is the subshell body that [`parse_pipeline_into_compound`] or
/// [`pipe_compound_into_compound`] builds.
fn is_compound_stage(cl: &CommandLine) -> bool {
    matches!(
        cl.as_slice(),
        [
            (Item::Function { name, .. }, Some(Connector::Semi)),
            (Item::Pipeline(..) | Item::CompoundPipeline { .. }, None)
        ] if name == COMPOUND_STAGE
    )
}

/// Fill the here-documents of a compound stage in the order they appear in the source.
fn resolve_compound_stage_heredocs(
    cl: &mut CommandLine,
    read_line: &mut dyn FnMut(&str) -> Option<String>,
) -> Result<(), String> {
    // `compound | compound2`: the first compound's here-documents come before the function's.
    if let [
        (Item::Function { body, .. }, _),
        (Item::CompoundPipeline { compound, .. }, _),
    ] = cl.as_mut_slice()
    {
        let mut first = vec![(
            std::mem::replace(&mut **compound, Item::Group(Vec::new())),
            None,
        )];
        resolve_heredocs(&mut first, read_line)?;
        **compound = first.pop().unwrap().0;
        return resolve_heredocs(body, read_line);
    }
    let [
        (Item::Function { body, .. }, _),
        (Item::Pipeline(stages, _), _),
    ] = cl.as_mut_slice()
    else {
        return Ok(());
    };
    let call = stages
        .iter()
        .position(is_compound_stage_call)
        .unwrap_or(stages.len());
    for cmd in &mut stages[..call] {
        resolve_command_heredocs(cmd, read_line)?;
    }
    // `cmd | compound | compound2` puts a `compound | compound2` stage in the body.
    if is_compound_stage(body) {
        resolve_compound_stage_heredocs(body, read_line)?;
    } else {
        resolve_heredocs(body, read_line)?;
    }
    for cmd in &mut stages[call..] {
        resolve_command_heredocs(cmd, read_line)?;
    }
    Ok(())
}

/// Fill the here-documents of one simple command.
fn resolve_command_heredocs(
    cmd: &mut Command,
    read_line: &mut dyn FnMut(&str) -> Option<String>,
) -> Result<(), String> {
    for redir in &mut cmd.redirects {
        if let Redirect::HereDoc(_, delim, body, strip, _) = redir {
            *body = read_heredoc_body(delim, *strip, read_line)?;
        }
    }
    Ok(())
}

/// Whether `word` holds an array literal, `name=(…)`, which the tokenizer encodes as two adjacent literals.
pub(crate) fn is_array_literal(word: &[WordPart]) -> bool {
    word.windows(2).any(
        |pair| matches!(pair, [WordPart::Literal(_), WordPart::Literal(list)] if list.starts_with('(')),
    )
}

/// Whether `tok` begins a compound command.
fn opens_a_compound(tok: &Token) -> bool {
    match tok {
        Token::LParen => true,
        Token::Word(w) => {
            matches!(
                w.as_str(),
                "{" | "if" | "while" | "until" | "for" | "case" | "[["
            )
        }
        _ => false,
    }
}

/// Parse one compound command starting at `tokens[0]`.
fn parse_compound(tokens: &[Token]) -> Result<(Item, &[Token]), String> {
    match &tokens[0] {
        Token::LParen => {
            let (group, rest) = parse_command_line(&tokens[1..], &[")"])?;
            let rest = expect_rparen(rest)?;
            if group.is_empty() {
                return Err("empty group".into());
            }
            Ok((Item::Subshell(group), rest))
        }
        Token::Word(w) if w == "{" => {
            let (group, rest) = parse_command_line(&tokens[1..], &["}"])?;
            let rest = expect_word(rest, "}")?;
            Ok((Item::Group(group), rest))
        }
        Token::Word(w) if w == "if" => parse_if(&tokens[1..]),
        Token::Word(w) if w == "while" => parse_while_until(&tokens[1..], false),
        Token::Word(w) if w == "until" => parse_while_until(&tokens[1..], true),
        Token::Word(w) if w == "for" => parse_for(&tokens[1..]),
        Token::Word(w) if w == "case" => parse_case(&tokens[1..]),
        Token::Word(w) if w == "[[" => parse_conditional(&tokens[1..]),
        other => Err(format!("unexpected '{}'", tok_name(other))),
    }
}

/// Expect `)` at the front of the slice, consuming it.
fn expect_rparen(tokens: &[Token]) -> Result<&[Token], String> {
    match tokens.first() {
        Some(Token::RParen) => Ok(&tokens[1..]),
        Some(t) => Err(format!("expected ')', got '{}'", tok_name(t))),
        None => Err("expected ')'".into()),
    }
}

fn expect_word<'a>(tokens: &'a [Token], word: &str) -> Result<&'a [Token], String> {
    match tokens.first() {
        Some(Token::Word(w)) if w == word => Ok(&tokens[1..]),
        Some(t) => Err(format!("expected '{}', got '{}'", word, tok_name(t))),
        None => Err(format!("expected '{}'", word)),
    }
}

/// Parse `if cond; then body; [elif cond; then body;]... [else body;] fi`
/// Assumes the `if` keyword has already been consumed.
fn parse_if(tokens: &[Token]) -> Result<(Item, &[Token]), String> {
    let mut branches = Vec::new();
    let mut rest = tokens;

    // Parse the initial `if` condition and body
    let (cond, r) = parse_command_line(rest, &["then"])?;
    rest = expect_word(r, "then")?;
    let (body, r) = parse_command_line(rest, &["elif", "else", "fi"])?;
    rest = r;
    branches.push((cond, body));

    // Parse any `elif` branches
    while rest.first() == Some(&Token::Word("elif".into())) {
        rest = &rest[1..];
        let (cond, r) = parse_command_line(rest, &["then"])?;
        rest = expect_word(r, "then")?;
        let (body, r) = parse_command_line(rest, &["elif", "else", "fi"])?;
        rest = r;
        branches.push((cond, body));
    }

    // Parse optional `else`
    let else_body = if rest.first() == Some(&Token::Word("else".into())) {
        rest = &rest[1..];
        let (body, r) = parse_command_line(rest, &["fi"])?;
        rest = r;
        Some(body)
    } else {
        None
    };

    rest = expect_word(rest, "fi")?;

    Ok((
        Item::If {
            branches,
            else_body,
        },
        rest,
    ))
}

/// Parse `while cond; do body; done` or `until cond; do body; done`.
fn parse_while_until(tokens: &[Token], is_until: bool) -> Result<(Item, &[Token]), String> {
    let (condition, rest) = parse_command_line(tokens, &["do"])?;
    let rest = expect_word(rest, "do")?;
    let (body, rest) = parse_command_line(rest, &["done"])?;
    let rest = expect_word(rest, "done")?;
    let item = if is_until {
        Item::Until { condition, body }
    } else {
        Item::While { condition, body }
    };
    Ok((item, rest))
}

/// Parse `for var [in word...]; do body; done`.
fn parse_for(tokens: &[Token]) -> Result<(Item, &[Token]), String> {
    // Expect variable name
    let var = match tokens.first() {
        Some(Token::Word(w)) => w.clone(),
        Some(t) => {
            return Err(format!(
                "expected variable name after 'for', got '{}'",
                tok_name(t)
            ));
        }
        None => return Err("expected variable name after 'for'".into()),
    };
    let mut rest = &tokens[1..];

    // Optional `in word...` — terminated by `;` or `do`
    let mut words = Vec::new();
    if rest.first() == Some(&Token::Word("in".into())) {
        rest = &rest[1..];
        while !rest.is_empty() {
            // Stop at `;` or `do`
            match rest.first() {
                Some(Token::Semi) => {
                    rest = &rest[1..];
                    break;
                }
                Some(Token::Word(w)) if w == "do" => break,
                Some(tok) if is_word_token(tok) => {
                    words.push(tok_to_word(tok));
                    rest = &rest[1..];
                }
                _ => break,
            }
        }
    } else if rest.first() == Some(&Token::Semi) {
        rest = &rest[1..];
    }

    let rest = expect_word(rest, "do")?;
    let (body, rest) = parse_command_line(rest, &["done"])?;
    let rest = expect_word(rest, "done")?;

    Ok((Item::For { var, words, body }, rest))
}

/// Parse `case word in [pattern [| pattern]...) body ;;]... esac`.
fn parse_case(tokens: &[Token]) -> Result<(Item, &[Token]), String> {
    // Expect the word to match on
    let word = match tokens.first() {
        Some(tok) if is_word_token(tok) => tok_to_word(tok),
        Some(t) => return Err(format!("expected word after 'case', got '{}'", tok_name(t))),
        None => return Err("expected word after 'case'".into()),
    };
    let mut rest = &tokens[1..];
    rest = expect_word(rest, "in")?;
    // Skip optional ;
    if rest.first() == Some(&Token::Semi) {
        rest = &rest[1..];
    }

    let mut arms = Vec::new();
    while rest.first() != Some(&Token::Word("esac".into())) {
        if rest.is_empty() {
            return Err("expected 'esac'".into());
        }
        // Optional leading (
        if rest.first() == Some(&Token::LParen) {
            rest = &rest[1..];
        }
        // Parse patterns separated by |
        let mut patterns = Vec::new();
        loop {
            match rest.first() {
                Some(tok) if is_word_token(tok) => {
                    patterns.push(tok_to_word(tok));
                    rest = &rest[1..];
                }
                _ => return Err("expected pattern in case".into()),
            }
            if rest.first() == Some(&Token::Pipe) {
                rest = &rest[1..];
            } else {
                break;
            }
        }
        // Expect )
        rest = expect_rparen(rest)?;
        // Parse body, stopping at ;; or esac
        let (body, r) = parse_command_line(rest, &[";;", "esac"])?;
        rest = r;
        arms.push(CaseArm { patterns, body });
        // Consume ;; if present
        if rest.first() == Some(&Token::DoubleSemi) {
            rest = &rest[1..];
        }
    }
    rest = expect_word(rest, "esac")?;
    Ok((Item::Case { word, arms }, rest))
}

fn is_redirect_token(tok: &Token) -> bool {
    matches!(
        tok,
        Token::RedirectOut
            | Token::RedirectAppend
            | Token::RedirectIn
            | Token::RedirectClobber
            | Token::RedirectReadWrite
            | Token::DupOut
            | Token::DupIn
            | Token::AmpOut
            | Token::AmpAppend
            | Token::HereDoc
            | Token::HereDocStrip
    )
}

fn build_pipeline(tokens: &[&Token]) -> Result<Pipeline, String> {
    let mut pipeline = Vec::new();
    let mut env_prefix: Vec<(Word, Word)> = Vec::new();
    let mut args: Vec<Word> = Vec::new();
    let mut redirects: Vec<Redirect> = Vec::new();

    let mut i = 0;
    while i < tokens.len() {
        // Check for fd prefix: an IO number token before the redirect token
        let fd_prefix: Option<u32> = if let Token::IoNumber(fd) = *tokens[i] {
            i += 1; // skip the digit, fall through to redirect handling
            Some(fd)
        } else {
            None
        };

        match tokens[i] {
            Token::Pipe => {
                if args.is_empty() {
                    return Err("expected command before '|'".into());
                }
                pipeline.push(Command {
                    env: std::mem::take(&mut env_prefix),
                    args: std::mem::take(&mut args),
                    redirects: std::mem::take(&mut redirects),
                });
            }
            Token::RedirectOut
            | Token::RedirectAppend
            | Token::RedirectClobber
            | Token::RedirectIn
            | Token::RedirectReadWrite
            | Token::DupOut
            | Token::DupIn
            | Token::AmpOut
            | Token::AmpAppend
            | Token::HereDoc
            | Token::HereDocStrip => {
                let tok = tokens[i].clone();
                i += 1;
                if i >= tokens.len() || !is_word_token(tokens[i]) {
                    return Err(format!("expected filename after '{}'", tok_name(&tok)));
                }
                let word = tok_to_word(tokens[i]);
                let redir = match tok {
                    Token::RedirectOut => Redirect::Write(fd_prefix.unwrap_or(1), word),
                    Token::RedirectAppend => Redirect::Append(fd_prefix.unwrap_or(1), word),
                    Token::RedirectClobber => Redirect::Clobber(fd_prefix.unwrap_or(1), word),
                    Token::RedirectIn => Redirect::Read(fd_prefix.unwrap_or(0), word),
                    Token::RedirectReadWrite => Redirect::ReadWrite(fd_prefix.unwrap_or(0), word),
                    Token::DupOut => Redirect::DupWrite(fd_prefix.unwrap_or(1), word),
                    Token::DupIn => Redirect::DupRead(fd_prefix.unwrap_or(0), word),
                    Token::AmpOut | Token::AmpAppend => {
                        redirects.push(if tok == Token::AmpOut {
                            Redirect::Write(1, word)
                        } else {
                            Redirect::Append(1, word)
                        });
                        Redirect::DupWrite(2, vec![WordPart::Literal("1".into())])
                    }
                    Token::HereDoc => {
                        let delim = word_to_str(&word).unwrap_or_default();
                        let quoted = word.iter().any(|p| {
                            matches!(p, WordPart::SingleQuoted(_) | WordPart::DoubleQuoted(_))
                        });
                        Redirect::HereDoc(
                            fd_prefix.unwrap_or(0),
                            delim,
                            String::new(),
                            false,
                            quoted,
                        )
                    }
                    Token::HereDocStrip => {
                        let delim = word_to_str(&word).unwrap_or_default();
                        let quoted = word.iter().any(|p| {
                            matches!(p, WordPart::SingleQuoted(_) | WordPart::DoubleQuoted(_))
                        });
                        Redirect::HereDoc(
                            fd_prefix.unwrap_or(0),
                            delim,
                            String::new(),
                            true,
                            quoted,
                        )
                    }
                    _ => unreachable!(),
                };
                redirects.push(redir);
            }
            Token::Word(_) | Token::WordParts(_) => {
                let word = tok_to_word(tokens[i]);
                // KEY=VALUE before the command name is an env prefix
                if args.is_empty() {
                    match tokens[i] {
                        Token::Word(w) => {
                            if let Some(eq) = w.find('=') {
                                env_prefix.push((
                                    vec![WordPart::Literal(w[..eq].to_string())],
                                    vec![WordPart::Literal(w[eq + 1..].to_string())],
                                ));
                                i += 1;
                                continue;
                            }
                        }
                        Token::WordParts(parts) => {
                            if let Some(WordPart::Literal(s)) = parts.first()
                                && let Some(eq) = s.find('=')
                            {
                                let key = vec![WordPart::Literal(s[..eq].to_string())];
                                let mut val: Word =
                                    vec![WordPart::Literal(s[eq + 1..].to_string())];
                                val.extend_from_slice(&parts[1..]);
                                env_prefix.push((key, val));
                                i += 1;
                                continue;
                            }
                        }
                        _ => {}
                    }
                }
                args.push(word);
            }
            _ => return Err(format!("unexpected token: {}", tok_name(tokens[i]))),
        }
        i += 1;
    }

    if args.is_empty() && env_prefix.is_empty() && redirects.is_empty() {
        return Err("expected command".into());
    }
    pipeline.push(Command {
        env: env_prefix,
        args,
        redirects,
    });

    Ok(pipeline)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(input: &str) -> Result<CommandLine, String> {
        parse(input)
    }

    /// Helper: extract the literal string from a Word (panics if not all literal/single-quoted).
    fn word_str(w: &Word) -> String {
        word_to_str(w).expect("expected literal word")
    }

    /// Helper: extract string args from a pipeline command.
    fn cmd_args(cmd: &Command) -> Vec<String> {
        cmd.args.iter().map(word_str).collect()
    }

    fn pipelines(cl: &CommandLine) -> Vec<(&[Command], Option<Connector>)> {
        cl.iter()
            .map(|(item, c)| match item {
                Item::Pipeline(p, _) => (p.as_slice(), c.clone()),
                _ => panic!("expected pipeline"),
            })
            .collect()
    }

    #[test]
    fn line_continuations_do_not_create_words() {
        for (continued, joined) in [
            ("printf '%s' one \\\n  two", "printf '%s' one two"),
            (
                "if false || {\n  true; \\\n  }; then :; fi",
                "if false || {\n  true;   }; then :; fi",
            ),
            ("printf '%s' '' \\\n  \"\"", "printf '%s' '' \"\""),
        ] {
            assert_eq!(p(continued).unwrap(), p(joined).unwrap(), "{continued}");
        }
    }

    #[test]
    fn duplication_target_before_redirect_stays_a_word() {
        for (adjacent, spaced) in [
            ("echo hi 2>&1>out", "echo hi 2>&1 >out"),
            ("echo hi >&2>>out", "echo hi >&2 >>out"),
            ("cat 0<in 0<&0>out", "cat 0<in 0<&0 >out"),
            ("cat <&0<in", "cat <&0 <in"),
            ("cat <&3<>in", "cat <&3 <>in"),
            ("{ cat; } 0<&3>out", "{ cat; } 0<&3 >out"),
        ] {
            assert_eq!(p(adjacent).unwrap(), p(spaced).unwrap(), "{adjacent}");
        }
    }

    #[test]
    fn amp_redirect_is_stdout_then_stderr_to_stdout() {
        for (amp, spelled) in [
            ("echo hi &>out", "echo hi >out 2>&1"),
            ("echo hi&>>out", "echo hi >>out 2>&1"),
            ("{ echo hi; } &>out", "{ echo hi; } >out 2>&1"),
        ] {
            assert_eq!(p(amp).unwrap(), p(spelled).unwrap(), "{amp}");
        }
        assert_eq!(
            p("echo hi & >out").unwrap()[0].1,
            Some(Connector::Background)
        );
    }

    #[test]
    fn simple_command() {
        let result = p("ls -la /tmp").unwrap();
        let p = pipelines(&result);
        assert_eq!(p.len(), 1);
        assert_eq!(cmd_args(&p[0].0[0]), vec!["ls", "-la", "/tmp"]);
        assert_eq!(p[0].1, None);
    }

    #[test]
    fn pipeline() {
        let result = p("cat foo | grep bar").unwrap();
        let p = pipelines(&result);
        assert_eq!(p[0].0.len(), 2);
        assert_eq!(cmd_args(&p[0].0[0]), vec!["cat", "foo"]);
        assert_eq!(cmd_args(&p[0].0[1]), vec!["grep", "bar"]);
    }

    #[test]
    fn semicolons() {
        let result = p("echo a; echo b").unwrap();
        let p = pipelines(&result);
        assert_eq!(p.len(), 2);
        assert_eq!(cmd_args(&p[0].0[0]), vec!["echo", "a"]);
        assert_eq!(p[0].1, Some(Connector::Semi));
        assert_eq!(cmd_args(&p[1].0[0]), vec!["echo", "b"]);
        assert_eq!(p[1].1, None);
    }

    #[test]
    fn and_chain() {
        let result = p("true && echo yes").unwrap();
        let p = pipelines(&result);
        assert_eq!(p.len(), 2);
        assert_eq!(cmd_args(&p[0].0[0]), vec!["true"]);
        assert_eq!(p[0].1, Some(Connector::And));
    }

    #[test]
    fn or_chain() {
        let result = p("false || echo fallback").unwrap();
        let p = pipelines(&result);
        assert_eq!(p.len(), 2);
        assert_eq!(cmd_args(&p[0].0[0]), vec!["false"]);
        assert_eq!(p[0].1, Some(Connector::Or));
    }

    #[test]
    fn mixed_connectors() {
        let result = p("cmd1 && cmd2 || cmd3; cmd4").unwrap();
        let p = pipelines(&result);
        assert_eq!(p.len(), 4);
        assert_eq!(p[0].1, Some(Connector::And));
        assert_eq!(p[1].1, Some(Connector::Or));
        assert_eq!(p[2].1, Some(Connector::Semi));
        assert_eq!(p[3].1, None);
    }

    #[test]
    fn redirect_out() {
        let result = p("echo hello > out.txt").unwrap();
        let p = pipelines(&result);
        assert!(
            matches!(&p[0].0[0].redirects[0], Redirect::Write(1, w) if word_str(w) == "out.txt")
        );
    }

    #[test]
    fn redirect_append() {
        let result = p("echo hello >> out.txt").unwrap();
        let p = pipelines(&result);
        assert!(
            matches!(&p[0].0[0].redirects[0], Redirect::Append(1, w) if word_str(w) == "out.txt")
        );
    }

    #[test]
    fn redirect_in() {
        let result = p("cat < in.txt").unwrap();
        let p = pipelines(&result);
        assert!(matches!(&p[0].0[0].redirects[0], Redirect::Read(0, w) if word_str(w) == "in.txt"));
    }

    #[test]
    fn single_quotes() {
        let result = p("echo 'hello world'").unwrap();
        let p = pipelines(&result);
        assert_eq!(cmd_args(&p[0].0[0]), vec!["echo", "hello world"]);
    }

    #[test]
    fn double_quotes() {
        let result = p(r#"echo "hello world""#).unwrap();
        let p = pipelines(&result);
        // Double-quoted literal becomes DoubleQuoted([Literal("hello world")])
        assert_eq!(p[0].0[0].args.len(), 2);
    }

    #[test]
    fn escaped_in_double_quotes() {
        let result = p(r#"echo "hello \"world\"""#).unwrap();
        let p = pipelines(&result);
        assert_eq!(p[0].0[0].args.len(), 2);
    }

    #[test]
    fn empty_input() {
        assert!(p("").unwrap().is_empty());
    }

    #[test]
    fn collect_dollar_pub_leaves_the_rest() {
        let mut chars = "(echo é)é)".chars().peekable();
        let part = collect_dollar_pub(&mut chars).unwrap();
        assert_eq!(part, Some(WordPart::DollarParen("echo é".into())));
        assert_eq!(chars.collect::<String>(), "é)");
    }

    #[test]
    fn unterminated_quote() {
        assert!(p("echo 'hello").is_err());
    }

    #[test]
    fn bare_ampersand() {
        let result = p("echo hello &").unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].1, Some(Connector::Background));
    }

    #[test]
    fn simple_group() {
        let result = p("true && (echo a; echo b)").unwrap();
        assert_eq!(result.len(), 2);
        assert!(matches!(&result[0].0, Item::Pipeline(_, _)));
        assert_eq!(result[0].1, Some(Connector::And));
        match &result[1].0 {
            Item::Subshell(cl) => {
                let p = pipelines(cl);
                assert_eq!(p.len(), 2);
                assert_eq!(cmd_args(&p[0].0[0]), vec!["echo", "a"]);
                assert_eq!(cmd_args(&p[1].0[0]), vec!["echo", "b"]);
            }
            _ => panic!("expected subshell"),
        }
    }

    #[test]
    fn group_with_connector_after() {
        let result = p("(false || true) && echo ok").unwrap();
        assert_eq!(result.len(), 2);
        assert!(matches!(&result[0].0, Item::Subshell(_)));
        assert_eq!(result[0].1, Some(Connector::And));
        match &result[1].0 {
            Item::Pipeline(p, _) => assert_eq!(cmd_args(&p[0]), vec!["echo", "ok"]),
            _ => panic!("expected pipeline"),
        }
    }

    #[test]
    fn unterminated_group() {
        assert!(p("(echo hello").is_err());
    }

    #[test]
    fn unexpected_rparen() {
        assert!(p("echo hello)").is_err());
    }

    #[test]
    fn empty_group() {
        assert!(p("()").is_err());
    }

    #[test]
    fn if_then_fi() {
        let result = p("if true; then echo hello; fi").unwrap();
        assert_eq!(result.len(), 1);
        match &result[0].0 {
            Item::If {
                branches,
                else_body,
            } => {
                assert_eq!(branches.len(), 1);
                let cond = pipelines(&branches[0].0);
                assert_eq!(cmd_args(&cond[0].0[0]), vec!["true"]);
                let body = pipelines(&branches[0].1);
                assert_eq!(cmd_args(&body[0].0[0]), vec!["echo", "hello"]);
                assert!(else_body.is_none());
            }
            _ => panic!("expected if"),
        }
    }

    #[test]
    fn if_else() {
        let result = p("if false; then echo yes; else echo no; fi").unwrap();
        match &result[0].0 {
            Item::If {
                branches,
                else_body,
            } => {
                assert_eq!(branches.len(), 1);
                let body = pipelines(&branches[0].1);
                assert_eq!(cmd_args(&body[0].0[0]), vec!["echo", "yes"]);
                let eb = pipelines(else_body.as_ref().unwrap());
                assert_eq!(cmd_args(&eb[0].0[0]), vec!["echo", "no"]);
            }
            _ => panic!("expected if"),
        }
    }

    #[test]
    fn if_elif_else() {
        let result = p("if false; then echo a; elif true; then echo b; else echo c; fi").unwrap();
        match &result[0].0 {
            Item::If {
                branches,
                else_body,
            } => {
                assert_eq!(branches.len(), 2);
                let b0 = pipelines(&branches[0].1);
                assert_eq!(cmd_args(&b0[0].0[0]), vec!["echo", "a"]);
                let b1 = pipelines(&branches[1].1);
                assert_eq!(cmd_args(&b1[0].0[0]), vec!["echo", "b"]);
                let eb = pipelines(else_body.as_ref().unwrap());
                assert_eq!(cmd_args(&eb[0].0[0]), vec!["echo", "c"]);
            }
            _ => panic!("expected if"),
        }
    }

    #[test]
    fn if_with_connector() {
        let result = p("if true; then echo yes; fi && echo after").unwrap();
        assert_eq!(result.len(), 2);
        assert!(matches!(&result[0].0, Item::If { .. }));
        assert_eq!(result[0].1, Some(Connector::And));
    }

    #[test]
    fn unterminated_if() {
        assert!(p("if true; then echo hello").is_err());
    }

    #[test]
    fn if_missing_then() {
        assert!(p("if true; echo hello; fi").is_err());
    }

    #[test]
    fn var_expansion_preserved() {
        // Parser should preserve $FOO as a Var node, not expand it
        let result = p("echo $FOO").unwrap();
        let p = pipelines(&result);
        assert_eq!(p[0].0[0].args.len(), 2);
        assert!(matches!(&p[0].0[0].args[1][0], WordPart::Var(name) if name == "FOO"));
    }

    #[test]
    fn var_expansion_braces_preserved() {
        let result = p("echo ${X}world").unwrap();
        let p = pipelines(&result);
        assert_eq!(p[0].0[0].args.len(), 2);
        assert!(matches!(&p[0].0[0].args[1][0], WordPart::Var(name) if name == "X"));
        assert!(matches!(&p[0].0[0].args[1][1], WordPart::Literal(s) if s == "world"));
    }

    #[test]
    fn single_quotes_no_expansion() {
        let result = p("echo '$FOO'").unwrap();
        let p = pipelines(&result);
        assert_eq!(cmd_args(&p[0].0[0]), vec!["echo", "$FOO"]);
    }

    #[test]
    fn env_prefix() {
        let result = p("FOO=bar BAZ=qux echo hello").unwrap();
        match &result[0].0 {
            Item::Pipeline(p, _) => {
                assert_eq!(p[0].env.len(), 2);
                assert_eq!(word_str(&p[0].env[0].0), "FOO");
                assert_eq!(word_str(&p[0].env[0].1), "bar");
                assert_eq!(word_str(&p[0].env[1].0), "BAZ");
                assert_eq!(word_str(&p[0].env[1].1), "qux");
                assert_eq!(cmd_args(&p[0]), vec!["echo", "hello"]);
            }
            _ => panic!("expected pipeline"),
        }
    }

    #[test]
    fn backtick_preserved() {
        let result = p("echo `ls`").unwrap();
        let p = pipelines(&result);
        assert!(matches!(&p[0].0[0].args[1][0], WordPart::Backtick(cmd) if cmd == "ls"));
    }

    #[test]
    fn double_quote_var_preserved() {
        let result = p(r#"echo "$FOO world""#).unwrap();
        let p = pipelines(&result);
        match &p[0].0[0].args[1][0] {
            WordPart::DoubleQuoted(parts) => {
                assert!(matches!(&parts[0], WordPart::Var(name) if name == "FOO"));
                assert!(matches!(&parts[1], WordPart::Literal(s) if s == " world"));
            }
            _ => panic!("expected double-quoted"),
        }
    }

    #[test]
    fn unexpected_token_digit_paren() {
        assert!(p("1(").is_err());
        assert!(p("0(").is_err());
        assert!(p("2(").is_err());
        assert!(p("99(").is_err());
    }

    #[test]
    fn unexpected_token_double_semi() {
        assert!(p(";;").is_err());
    }

    #[test]
    fn definite_errors_are_told_from_incomplete_input() {
        for input in [
            ")",
            "fi",
            "case x; in",
            "echo >",
            "| echo",
            "( )",
            "echo a; ;;",
            "echo *(N)",
            "echo a (",
            "[[ a ; b ]]",
            "[[ ]]",
        ] {
            let err = p(input).unwrap_err();
            assert!(is_definite_error(&err), "{input:?}: {err}");
        }
        for input in [
            "if true; then",
            "for i in a",
            "case x in",
            "{ echo a",
            "( echo a",
            "echo a |",
            "echo \"a",
            "echo 'a",
            "echo $(a",
            "f()",
            "[[ -n a",
            "[[ -n a\n&& -n b",
        ] {
            let err = p(input).unwrap_err();
            assert!(!is_definite_error(&err), "{input:?}: {err}");
        }
    }

    /// Each nestable form, written so that it uses `levels` levels of nesting.
    fn nesting_forms(levels: usize) -> Vec<String> {
        // (opening, innermost, closing, levels used besides the repeated ones)
        [
            ("( ", ":", " )", 1),
            ("{ ", ":", "; }", 1),
            ("if :; then ", ":", "; fi", 1),
            ("while :; do ", ":", "; done", 1),
            ("for v in a; do ", ":", "; done", 1),
            ("case a in a) ", ":", " ;; esac", 1),
            ("f() { ", ":", "; }", 1),
            // The last group's body is one more level.
            ("{ :; } | ", "{ :; }", "", 2),
            // Words are read before the command line is entered.
            ("${v:-", "x", "}", 0),
            ("$(echo ", "x", ")", 0),
        ]
        .into_iter()
        .map(|(open, inner, close, other)| {
            let repeat = levels - other;
            format!("{}{inner}{}", open.repeat(repeat), close.repeat(repeat))
        })
        .collect()
    }

    #[test]
    fn nesting_over_the_limit_is_a_definite_error() {
        for input in nesting_forms(MAX_NESTING + 1) {
            let err = p(&input).map(|_| "Ok").unwrap_err();
            assert_eq!(err, "nesting too deep", "{input}");
            assert!(is_definite_error(&err), "{input}");
        }
    }

    #[test]
    fn nesting_at_the_limit_parses_on_a_small_stack() {
        std::thread::Builder::new()
            .stack_size(1024 * 1024)
            .spawn(|| {
                for input in nesting_forms(MAX_NESTING) {
                    if let Err(err) = p(&input) {
                        panic!("{input}: {err}");
                    }
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }

    fn lit(s: &str) -> WordPart {
        WordPart::Literal(s.into())
    }

    fn simple(args: &[&str]) -> Command {
        Command {
            env: Vec::new(),
            args: args.iter().map(|a| vec![lit(a)]).collect(),
            redirects: Vec::new(),
        }
    }

    fn compound_call(redirects: Vec<Redirect>) -> Command {
        Command {
            env: Vec::new(),
            args: vec![
                vec![lit(""), lit(COMPOUND_STAGE)],
                vec![WordPart::DoubleQuoted(vec![WordPart::Var("@".into())])],
            ],
            redirects,
        }
    }

    #[test]
    fn a_pipe_into_a_loop_becomes_a_function_stage_in_a_subshell() {
        let cl = p("a | while read l; do b; done").unwrap();
        let body = vec![(
            Item::While {
                condition: vec![(
                    Item::Pipeline(vec![simple(&["read", "l"])], false),
                    Some(Connector::Semi),
                )],
                body: vec![(
                    Item::Pipeline(vec![simple(&["b"])], false),
                    Some(Connector::Semi),
                )],
            },
            None,
        )];
        let expected = vec![(
            Item::Subshell(vec![
                (
                    Item::Function {
                        name: COMPOUND_STAGE.into(),
                        body,
                    },
                    Some(Connector::Semi),
                ),
                (
                    Item::Pipeline(vec![simple(&["a"]), compound_call(Vec::new())], false),
                    None,
                ),
            ]),
            None,
        )];
        assert_eq!(cl, expected);
    }

    #[test]
    fn a_piped_group_gives_its_body_to_the_stage_and_keeps_redirects_and_tail() {
        let cl = p("! a | { b; } 2>e | c && d").unwrap();
        let [
            (
                Item::CompoundPipeline {
                    compound,
                    tail,
                    negated: true,
                },
                Some(Connector::And),
            ),
            (Item::Pipeline(..), None),
        ] = cl.as_slice()
        else {
            panic!("{cl:?}");
        };
        assert!(tail.is_empty());
        let Item::Subshell(inner) = compound.as_ref() else {
            panic!("{compound:?}");
        };
        let expected = vec![
            (
                Item::Function {
                    name: COMPOUND_STAGE.into(),
                    body: vec![(
                        Item::Pipeline(vec![simple(&["b"])], false),
                        Some(Connector::Semi),
                    )],
                },
                Some(Connector::Semi),
            ),
            (
                Item::Pipeline(
                    vec![
                        simple(&["a"]),
                        compound_call(vec![Redirect::Write(2, vec![lit("e")])]),
                        simple(&["c"]),
                    ],
                    false,
                ),
                None,
            ),
        ];
        assert_eq!(inner, &expected);
    }

    #[test]
    fn a_piped_subshell_gives_its_body_to_the_stage() {
        let cl = p("a | ( b )").unwrap();
        let [(Item::Subshell(inner), None)] = cl.as_slice() else {
            panic!("{cl:?}");
        };
        assert!(matches!(
            inner.as_slice(),
            [(Item::Function { body, .. }, _), _]
                if body == &vec![(Item::Pipeline(vec![simple(&["b"])], false), None)]
        ));
    }

    #[test]
    fn here_documents_around_a_compound_stage_fill_in_source_order() {
        let mut lines = ["one", "A", "two", "B", "three", "C"]
            .into_iter()
            .map(String::from);
        let cl = parse_with_reader("cat <<A | while read l; do cat <<B; done <<C", &mut |_| {
            lines.next()
        })
        .unwrap();
        let [(Item::Subshell(inner), None)] = cl.as_slice() else {
            panic!("{cl:?}");
        };
        let [
            (Item::Function { body, .. }, _),
            (Item::Pipeline(stages, _), _),
        ] = inner.as_slice()
        else {
            panic!("{inner:?}");
        };
        let heredoc = |cmd: &Command| match cmd.redirects.as_slice() {
            [Redirect::HereDoc(_, _, body, _, _)] => body.clone(),
            other => panic!("{other:?}"),
        };
        let [
            (
                Item::While {
                    body: loop_body, ..
                },
                _,
            ),
        ] = body.as_slice()
        else {
            panic!("{body:?}");
        };
        let [(Item::Pipeline(inner_cat, _), _)] = loop_body.as_slice() else {
            panic!("{loop_body:?}");
        };
        assert_eq!(heredoc(&stages[0]), "one\n");
        assert_eq!(heredoc(&inner_cat[0]), "two\n");
        assert_eq!(heredoc(&stages[1]), "three\n");
    }

    #[test]
    fn an_escaped_wildcard_is_quoted_and_other_escapes_are_plain_text() {
        let cl = p(r"a\*b\?\[ *\\\ \$\] ${x:-c\*}").unwrap();
        let sq = |s: &str| WordPart::SingleQuoted(s.into());
        assert_eq!(
            pipelines(&cl)[0].0[0].args,
            vec![
                vec![lit("a"), sq("*"), lit("b"), sq("?"), sq("[")],
                vec![lit(r"*\ $]")],
                vec![WordPart::VarOp(
                    "x".into(),
                    "-".into(),
                    vec![lit("c"), sq("*")],
                    true
                )],
            ]
        );
    }

    #[test]
    fn an_array_literal_is_two_adjacent_literals_and_an_escaped_one_is_one() {
        let cl = p("x=(1 \"2 3\") y=\\(a\\) z+=() cmd w=(4)").unwrap();
        let cmd = &pipelines(&cl)[0].0[0];
        assert_eq!(
            cmd.env,
            vec![
                (vec![lit("x")], vec![lit(""), lit("(1 \"2 3\")")]),
                (vec![lit("y")], vec![lit("(a)")]),
                (vec![lit("z+")], vec![lit(""), lit("()")]),
            ]
        );
        assert_eq!(cmd.args[1], vec![lit("w="), lit("(4)")]);
        assert!(is_array_literal(&cmd.env[0].1));
        assert!(!is_array_literal(&cmd.env[1].1));
        assert!(is_array_literal(&cmd.env[2].1));
        assert!(is_array_literal(&cmd.args[1]));
        assert!(!is_array_literal(&[
            lit("a"),
            WordPart::Var("b".into()),
            lit("(c)")
        ]));
    }
}
