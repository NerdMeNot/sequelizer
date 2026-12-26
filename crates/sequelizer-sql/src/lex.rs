//! The lexer: exact tokens for a dialect, in one pass, for a whole text or
//! one line at a time.
//!
//! Every byte belongs to exactly one token, tokens end on character
//! boundaries, and nothing here panics on any input. Constructs that can
//! span lines (block comments, strings, dollar quotes, quoted names) carry a
//! [`LineState`], so an editor relexes only the lines that changed. What
//! differs between dialects is read from their rules.

use std::ops::Range;

use crate::Dialect;
use crate::dialect::{Operators, Rules, rules};
use crate::keywords::Category;

/// What a token is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenKind {
    Keyword,
    Identifier,
    QuotedIdentifier,
    String,
    Number,
    Operator,
    Punctuation,
    Comment,
    Parameter,
    Whitespace,
    Unknown,
}

/// A token: its kind and its byte range in the text.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Token {
    pub kind: TokenKind,
    pub range: Range<usize>,
}

/// How a string treats backslashes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StringKind {
    /// `'…'`, `B'…'`, `X'…'`, `N'…'`, `U&'…'`: only `''` escapes a quote.
    Standard,
    /// `E'…'`, and any `'…'` of MySQL's: a backslash escapes the next
    /// character too.
    Escape,
    /// MySQL's `"…"`, the same.
    Double,
}

/// What is still open at the start of a line.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum LineState {
    #[default]
    Normal,
    BlockComment {
        depth: u32,
    },
    String {
        quote: StringKind,
    },
    DollarQuote {
        tag: Box<str>,
    },
    /// A name quoted with `"…"`.
    QuotedIdentifier,
    /// A name quoted some other way, waiting for `close`: SQLite's
    /// `` `…` `` and `[…]`.
    QuotedName {
        close: u8,
    },
}

/// How a token is coloured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Highlight {
    Keyword,
    Type,
    Function,
    Identifier,
    String,
    Number,
    Comment,
    Operator,
    Punctuation,
    Parameter,
    Error,
}

/// The tokens of a text. See [`tokens`].
#[derive(Debug, Clone)]
pub struct Tokens<'a> {
    text: &'a str,
    pos: usize,
    state: LineState,
    rules: &'static Rules,
}

impl Tokens<'_> {
    /// What is open where lexing has reached: [`LineState::Normal`] unless a
    /// comment, string, dollar quote or quoted name is still unfinished.
    #[must_use]
    pub const fn state(&self) -> &LineState {
        &self.state
    }
}

impl Iterator for Tokens<'_> {
    type Item = Token;

    fn next(&mut self) -> Option<Token> {
        if self.pos >= self.text.len() {
            return None;
        }
        let start = self.pos;
        let (kind, end, state) = scan(self.rules, self.text, start, &self.state);
        // `scan` always moves forward; this guards the loop regardless.
        let end = end.max(start + 1).min(self.text.len());
        self.pos = end;
        self.state = state;
        Some(Token {
            kind,
            range: start..end,
        })
    }
}

/// Every token of `text`, from a normal start.
#[must_use]
pub fn tokens(dialect: Dialect, text: &str) -> Tokens<'_> {
    tokens_from(dialect, text, LineState::Normal)
}

/// Every token of `text`, starting inside whatever `start` says is open.
#[must_use]
pub fn tokens_from(dialect: Dialect, text: &str, start: LineState) -> Tokens<'_> {
    Tokens {
        text,
        pos: 0,
        state: start,
        rules: rules(dialect),
    }
}

/// The tokens of one line (without its line break), and the state at the
/// start of the next line.
#[must_use]
pub fn line_tokens(dialect: Dialect, line: &str, start: &LineState) -> (Vec<Token>, LineState) {
    // The state is cloned so the caller keeps its copy for the next relex.
    let mut tokens = tokens_from(dialect, line, start.clone());
    let list: Vec<Token> = tokens.by_ref().collect();
    (list, tokens.state)
}

/// The coloured spans of one line (ranges within the line; whitespace has
/// none), and the state at the start of the next line.
#[must_use]
pub fn lex_line(
    dialect: Dialect,
    line: &str,
    start: &LineState,
) -> (Vec<(Range<usize>, Highlight)>, LineState) {
    let (list, state) = line_tokens(dialect, line, start);
    (highlights_in(dialect, line, &list), state)
}

/// Colours for PostgreSQL tokens of one line. See [`highlights_in`].
#[must_use]
pub fn highlights(line: &str, list: &[Token]) -> Vec<(Range<usize>, Highlight)> {
    highlights_in(Dialect::Postgres, line, list)
}

/// Colours for tokens of one line. A word's colour can depend on its
/// neighbours on the same line: `count(` is a function, `::date` a type.
#[must_use]
pub fn highlights_in(
    dialect: Dialect,
    line: &str,
    list: &[Token],
) -> Vec<(Range<usize>, Highlight)> {
    let rules = rules(dialect);
    let significant: Vec<&Token> = list
        .iter()
        .filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment))
        .collect();
    let text_of = |t: &Token| line.get(t.range.clone()).unwrap_or("");
    let blanks = blanks_at(&significant, &text_of);
    // Index of the current token among the significant ones.
    let mut here = 0_usize;
    list.iter()
        .filter_map(|token| {
            if blanks.contains(&token.range.start) {
                here += 1;
                return Some((token.range.clone(), Highlight::Parameter));
            }
            let colour = match token.kind {
                TokenKind::Whitespace => return None,
                TokenKind::Comment => return Some((token.range.clone(), Highlight::Comment)),
                TokenKind::String => Highlight::String,
                TokenKind::Number => Highlight::Number,
                TokenKind::Operator => Highlight::Operator,
                TokenKind::Punctuation => Highlight::Punctuation,
                TokenKind::Parameter => Highlight::Parameter,
                TokenKind::Unknown => Highlight::Error,
                TokenKind::QuotedIdentifier => Highlight::Identifier,
                TokenKind::Keyword | TokenKind::Identifier => {
                    let before = here.checked_sub(1).and_then(|i| significant.get(i));
                    let after = significant.get(here + 1);
                    let after_cast = before.is_some_and(|t| text_of(t) == "::");
                    let said = |back: usize| {
                        here.checked_sub(back)
                            .and_then(|i| significant.get(i))
                            .map_or("", |t| text_of(t))
                    };
                    // PRIMARY KEY is one thing, though `key` alone is
                    // usually a column.
                    if text_of(token).eq_ignore_ascii_case("key")
                        && is_any(said(1), &["primary", "foreign"])
                    {
                        here += 1;
                        return Some((token.range.clone(), Highlight::Keyword));
                    }
                    // `orders (` is a table, not a call, where the
                    // statement names one: past its schema, if it has one.
                    let naming = said(if said(1) == "." { 3 } else { 1 });
                    let called = after.is_some_and(|t| text_of(t) == "(")
                        && !is_any(naming, &["table", "into", "references", "exists"]);
                    word_colour(rules, token.kind, text_of(token), after_cast, called)
                }
            };
            here += 1;
            Some((token.range.clone(), colour))
        })
        .collect()
}

/// Where the pieces of each `:name` start, a question's filter where the
/// dialect has no such parameter of its own: the colon and its word. Not
/// in `[1:n]`, a slice.
fn blanks_at<'t>(significant: &[&Token], text_of: &impl Fn(&Token) -> &'t str) -> Vec<usize> {
    let mut brackets = 0_usize;
    let mut starts = Vec::new();
    for pair in significant.windows(2) {
        let [colon, word] = pair else { continue };
        match text_of(colon) {
            "[" => brackets += 1,
            "]" => brackets = brackets.saturating_sub(1),
            ":" if brackets == 0
                && colon.range.end == word.range.start
                && matches!(word.kind, TokenKind::Keyword | TokenKind::Identifier) =>
            {
                starts.extend([colon.range.start, word.range.start]);
            }
            _ => {}
        }
    }
    starts
}

/// Whether `word` is one of `words`, in any case.
fn is_any(word: &str, words: &[&str]) -> bool {
    words.iter().any(|w| word.eq_ignore_ascii_case(w))
}

fn word_colour(
    rules: &Rules,
    kind: TokenKind,
    word: &str,
    after_cast: bool,
    called: bool,
) -> Highlight {
    let ambiguous = rules.is_ambiguous_type(word);
    if rules.is_type(word) && (!ambiguous || after_cast) {
        return Highlight::Type;
    }
    match kind {
        TokenKind::Keyword if called && rules.is_function_keyword(word) => Highlight::Function,
        TokenKind::Keyword
            if rules.keyword(word) == Some(Category::Unreserved) && rules.is_common_name(word) =>
        {
            Highlight::Identifier
        }
        TokenKind::Keyword => Highlight::Keyword,
        _ if called => Highlight::Function,
        _ => Highlight::Identifier,
    }
}

/// The state inside a name quoted up to `close`.
const fn quoted_state(close: u8) -> LineState {
    if close == b'"' {
        LineState::QuotedIdentifier
    } else {
        LineState::QuotedName { close }
    }
}

/// One token starting at `pos`, given what is open there.
fn scan(rules: &Rules, text: &str, pos: usize, state: &LineState) -> (TokenKind, usize, LineState) {
    let bytes = text.as_bytes();
    match state {
        LineState::Normal => scan_normal(rules, text, pos),
        LineState::BlockComment { depth } => {
            let (end, state) = block_comment(rules, bytes, pos, *depth);
            (TokenKind::Comment, end, state)
        }
        LineState::String { quote } => open_string(bytes, pos, *quote),
        LineState::DollarQuote { tag } => {
            let (end, state) = dollar_body(text, pos, tag);
            (TokenKind::String, end, state)
        }
        LineState::QuotedIdentifier => open_quoted(rules, bytes, pos, b'"'),
        LineState::QuotedName { close } => open_quoted(rules, bytes, pos, *close),
    }
}

const fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

/// A letter, `_`, or any byte of a non-ASCII character.
const fn is_word_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b >= 0x80
}

const fn is_word_char(b: u8) -> bool {
    is_word_start(b) || b.is_ascii_digit() || b == b'$'
}

fn at(bytes: &[u8], i: usize) -> Option<u8> {
    bytes.get(i).copied()
}

fn scan_normal(rules: &Rules, text: &str, pos: usize) -> (TokenKind, usize, LineState) {
    let bytes = text.as_bytes();
    let normal = |kind, end| (kind, end, LineState::Normal);
    let Some(first) = at(bytes, pos) else {
        return normal(TokenKind::Unknown, pos + 1);
    };
    let next = at(bytes, pos + 1);
    let line_comment = |b: u8| {
        let start = rules.comments.line.as_bytes();
        let is_one = start.first() == Some(&b)
            && bytes.get(pos..).is_some_and(|rest| rest.starts_with(start));
        let after = at(bytes, pos + start.len());
        (is_one && (!rules.comments.spaced || after.is_none_or(is_space)))
            || (rules.comments.hash && b == b'#')
    };
    match first {
        b if is_space(b) => normal(TokenKind::Whitespace, run(bytes, pos, is_space)),
        // Words are the commonest token and nothing else starts with a
        // letter, so they go before the rule lookups.
        b if is_word_start(b) => word(rules, text, pos),
        b if b.is_ascii_digit() => normal(TokenKind::Number, number(rules, bytes, pos)),
        b if line_comment(b) => {
            let end = bytes
                .iter()
                .skip(pos)
                .position(|&b| b == b'\n')
                .map_or(bytes.len(), |n| pos + n);
            normal(TokenKind::Comment, end)
        }
        b'/' if next == Some(b'*') => {
            let (end, state) = block_comment(rules, bytes, pos + 2, 1);
            (TokenKind::Comment, end, state)
        }
        b'\'' => open_string(bytes, pos + 1, rules.strings.plain),
        b'"' if rules.strings.double => open_string(bytes, pos + 1, StringKind::Double),
        b if rules.opening(b).is_some() => {
            let close = rules.opening(b).map_or(b, |q| q.close);
            open_quoted(rules, bytes, pos + 1, close)
        }
        b'$' if rules.strings.dollar_quotes || rules.params.dollar_numbers => {
            dollar(rules, text, pos)
        }
        b'?' if rules.params.question => normal(
            TokenKind::Parameter,
            run(bytes, pos + 1, |b| b.is_ascii_digit()),
        ),
        b if rules.params.named.contains(&b) => named_parameter(rules, bytes, pos),
        b'.' if next.is_some_and(|b| b.is_ascii_digit()) => {
            normal(TokenKind::Number, number(rules, bytes, pos))
        }
        b':' if rules.cast && next == Some(b':') => normal(TokenKind::Operator, pos + 2),
        b if rules.punctuation.contains(&b) => normal(TokenKind::Punctuation, pos + 1),
        b if rules.operator_start(b) => match operator(rules, bytes, pos) {
            Some(end) => normal(TokenKind::Operator, end),
            None => normal(TokenKind::Unknown, pos + 1),
        },
        _ => {
            let width = text
                .get(pos..)
                .and_then(|s| s.chars().next())
                .map_or(1, char::len_utf8);
            normal(TokenKind::Unknown, pos + width)
        }
    }
}

fn run(bytes: &[u8], pos: usize, keep: impl Fn(u8) -> bool) -> usize {
    bytes
        .iter()
        .skip(pos)
        .position(|&b| !keep(b))
        .map_or(bytes.len(), |n| pos + n)
}

/// A word, or a string or name with a prefix (`E'`, `X'`, `U&'`, `U&"`).
fn word(rules: &Rules, text: &str, pos: usize) -> (TokenKind, usize, LineState) {
    let bytes = text.as_bytes();
    let end = run(bytes, pos, is_word_char);
    let prefix = text.get(pos..end).unwrap_or("");
    let quote = at(bytes, end);
    if quote == Some(b'\'')
        && let Some(kind) = rules.string_prefix(prefix)
    {
        return open_string(bytes, end + 1, kind);
    }
    if rules.strings.unicode && matches!(prefix, "u" | "U") && quote == Some(b'&') {
        match at(bytes, end + 1) {
            Some(b'\'') => return open_string(bytes, end + 2, StringKind::Standard),
            Some(b'"') => return open_quoted(rules, bytes, end + 2, b'"'),
            _ => {}
        }
    }
    let kind = if rules.keyword(prefix).is_some() {
        TokenKind::Keyword
    } else {
        TokenKind::Identifier
    };
    (kind, end, LineState::Normal)
}

fn open_string(bytes: &[u8], body: usize, quote: StringKind) -> (TokenKind, usize, LineState) {
    let (end, closed) = string_body(bytes, body, quote);
    let state = if closed {
        LineState::Normal
    } else {
        LineState::String { quote }
    };
    (TokenKind::String, end, state)
}

fn open_quoted(
    rules: &Rules,
    bytes: &[u8],
    body: usize,
    close: u8,
) -> (TokenKind, usize, LineState) {
    let doubled = rules.closing(close).is_none_or(|q| q.doubled);
    let (end, closed) = quoted_body(bytes, body, close, doubled);
    let state = if closed {
        LineState::Normal
    } else {
        quoted_state(close)
    };
    (TokenKind::QuotedIdentifier, end, state)
}

/// Scans a string body from `pos` to just past its closing quote. Returns
/// the end and whether it closed.
fn string_body(bytes: &[u8], pos: usize, quote: StringKind) -> (usize, bool) {
    let mut i = pos;
    let close = if quote == StringKind::Double {
        b'"'
    } else {
        b'\''
    };
    while let Some(b) = at(bytes, i) {
        match b {
            b'\\' if quote != StringKind::Standard => i += 2,
            b if b == close && at(bytes, i + 1) == Some(close) => i += 2,
            b if b == close => return (i + 1, true),
            _ => i += 1,
        }
    }
    (bytes.len(), false)
}

/// Scans a quoted name's body up to `close`; a doubled closer stands for
/// one when `doubled`.
fn quoted_body(bytes: &[u8], pos: usize, close: u8, doubled: bool) -> (usize, bool) {
    let mut i = pos;
    while let Some(b) = at(bytes, i) {
        if b != close {
            i += 1;
        } else if doubled && at(bytes, i + 1) == Some(close) {
            i += 2;
        } else {
            return (i + 1, true);
        }
    }
    (bytes.len(), false)
}

/// From just inside a block comment at `depth`, to just past the `*/` that
/// closes it, counting nested `/* */` where the dialect nests them.
fn block_comment(rules: &Rules, bytes: &[u8], pos: usize, depth: u32) -> (usize, LineState) {
    let mut i = pos;
    let mut depth = depth;
    while let Some(b) = at(bytes, i) {
        let next = at(bytes, i + 1);
        if rules.comments.nested && b == b'/' && next == Some(b'*') {
            depth = depth.saturating_add(1);
            i += 2;
        } else if b == b'*' && next == Some(b'/') {
            i += 2;
            depth = depth.saturating_sub(1);
            if depth == 0 || !rules.comments.nested {
                return (i, LineState::Normal);
            }
        } else {
            i += 1;
        }
    }
    (bytes.len(), LineState::BlockComment { depth })
}

/// `$1` (a parameter), `$tag$…$tag$` or `$$…$$` (a string), or a lone `$`.
fn dollar(rules: &Rules, text: &str, pos: usize) -> (TokenKind, usize, LineState) {
    let bytes = text.as_bytes();
    let next = at(bytes, pos + 1);
    if rules.params.dollar_numbers && next.is_some_and(|b| b.is_ascii_digit()) {
        let end = run(bytes, pos + 1, |b| b.is_ascii_digit());
        return (TokenKind::Parameter, end, LineState::Normal);
    }
    // `$name` where that is a parameter, else a `$` on its own.
    let alone = || {
        if rules.params.named.contains(&b'$') {
            named_parameter(rules, bytes, pos)
        } else {
            (TokenKind::Unknown, pos + 1, LineState::Normal)
        }
    };
    if !rules.strings.dollar_quotes {
        return alone();
    }
    let tag_end = if next.is_some_and(is_word_start) {
        run(bytes, pos + 1, |b| is_word_char(b) && b != b'$')
    } else {
        pos + 1
    };
    if at(bytes, tag_end) != Some(b'$') {
        return alone();
    }
    let tag = text.get(pos + 1..tag_end).unwrap_or("");
    let (end, state) = dollar_body(text, tag_end + 1, tag);
    (TokenKind::String, end, state)
}

fn dollar_body(text: &str, pos: usize, tag: &str) -> (usize, LineState) {
    let closing = format!("${tag}$");
    text.get(pos..)
        .and_then(|rest| rest.find(&closing))
        .map_or_else(
            || (text.len(), LineState::DollarQuote { tag: tag.into() }),
            |n| (pos + n + closing.len(), LineState::Normal),
        )
}

/// `:name`, `@name` or `$name`, with `::` parts and a `(…)` suffix allowed
/// where `::` is no cast (SQLite). With no name it is not a parameter.
fn named_parameter(rules: &Rules, bytes: &[u8], pos: usize) -> (TokenKind, usize, LineState) {
    // MySQL's own settings: `@@sql_mode`.
    let own = at(bytes, pos) == Some(b'@') && at(bytes, pos + 1) == Some(b'@');
    let mut i = pos + 1 + usize::from(own);
    let mut named = false;
    loop {
        match at(bytes, i) {
            Some(b) if is_word_char(b) => {
                named = true;
                i += 1;
            }
            Some(b':') if !rules.cast && at(bytes, i + 1) == Some(b':') => i += 2,
            Some(b'(') if named && !rules.cast => {
                let stop = run(bytes, i + 1, |b| b != b')' && !is_space(b));
                if at(bytes, stop) == Some(b')') {
                    i = stop + 1;
                }
                break;
            }
            _ => break,
        }
    }
    if named {
        (TokenKind::Parameter, i, LineState::Normal)
    } else {
        (TokenKind::Unknown, pos + 1, LineState::Normal)
    }
}

fn number(rules: &Rules, bytes: &[u8], pos: usize) -> usize {
    let separators = rules.numbers.separators;
    let digits = |from: usize, keep: fn(u8) -> bool| {
        run(bytes, from, |b| keep(b) || (separators && b == b'_'))
    };
    if at(bytes, pos) == Some(b'0') {
        let letter = at(bytes, pos + 1)
            .map(|b| b.to_ascii_lowercase())
            .filter(|r| rules.numbers.radixes.contains(r));
        let radix: Option<fn(u8) -> bool> = match letter {
            Some(b'x') => Some(|b: u8| b.is_ascii_hexdigit()),
            Some(b'o') => Some(|b: u8| matches!(b, b'0'..=b'7')),
            Some(b'b') => Some(|b: u8| matches!(b, b'0' | b'1')),
            _ => None,
        };
        if let Some(keep) = radix
            && at(bytes, pos + 2).is_some_and(keep)
        {
            return digits(pos + 2, keep);
        }
    }
    let whole = digits(pos, |b| b.is_ascii_digit());
    let fraction = if at(bytes, whole) == Some(b'.') && at(bytes, whole + 1) != Some(b'.') {
        digits(whole + 1, |b| b.is_ascii_digit())
    } else {
        whole
    };
    let exponent_digits = match (at(bytes, fraction), at(bytes, fraction + 1)) {
        (Some(b'e' | b'E'), Some(b'+' | b'-')) => Some(fraction + 2),
        (Some(b'e' | b'E'), _) => Some(fraction + 1),
        _ => None,
    };
    match exponent_digits {
        Some(from) if at(bytes, from).is_some_and(|b| b.is_ascii_digit()) => {
            digits(from, |b| b.is_ascii_digit())
        }
        _ => fraction,
    }
}

/// The end of the operator at `pos`, or `None` if none starts there.
fn operator(rules: &Rules, bytes: &[u8], pos: usize) -> Option<usize> {
    match rules.operators {
        Operators::Composed { chars, special } => Some(composed(bytes, pos, chars, special)),
        Operators::Fixed(ops) => {
            let rest = bytes.get(pos..)?;
            ops.iter()
                .find(|op| rest.starts_with(op.as_bytes()))
                .map(|op| pos + op.len())
        }
    }
}

/// PostgreSQL's rule: `--` or `/*` ends an operator, and a multi-character
/// operator ends in `+` or `-` only if it also holds one of `special`.
fn composed(bytes: &[u8], pos: usize, chars: &[u8], special: &[u8]) -> usize {
    let mut end = pos;
    while let Some(b) = at(bytes, end) {
        let next = at(bytes, end + 1);
        let comment = (b == b'-' && next == Some(b'-')) || (b == b'/' && next == Some(b'*'));
        if !chars.contains(&b) || (end > pos && comment) {
            break;
        }
        end += 1;
    }
    let has_special = bytes
        .get(pos..end)
        .is_some_and(|op| op.iter().any(|b| special.contains(b)));
    if !has_special {
        while end > pos + 1 && matches!(at(bytes, end - 1), Some(b'+' | b'-')) {
            end -= 1;
        }
    }
    end.max(pos + 1)
}
