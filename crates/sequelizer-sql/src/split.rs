//! Splitting a script into statements, as PostgreSQL would run them.

use std::ops::Range;

use crate::Dialect;
use crate::dialect::rules;
use crate::lex::{TokenKind, tokens};

/// The raw pieces between top-level semicolons, untrimmed, without the
/// semicolons. A body the dialect keeps whole (PostgreSQL's `BEGIN ATOMIC …
/// END`, SQLite's trigger `BEGIN … END`) keeps its inner semicolons.
pub(crate) fn chunks(dialect: Dialect, text: &str) -> Vec<Range<usize>> {
    let body = &rules(dialect).body;
    let mut out = Vec::new();
    let mut start = 0;
    // Inside a body: how many `END`s are still owed (a `CASE` owes one more).
    let mut depth = 0_u32;
    // How many of the body's opening keywords have just been read.
    let mut matched = 0_usize;
    // Whether the statement so far allows a body (`CREATE TRIGGER` for SQLite).
    let mut armed = body.after.is_empty();
    // Whether the last word was an `END` inside a body.
    let mut ended = false;
    for token in tokens(dialect, text) {
        let word = text.get(token.range.clone()).unwrap_or("");
        let keyword = |w: &str| token.kind == TokenKind::Keyword && word.eq_ignore_ascii_case(w);
        match token.kind {
            TokenKind::Whitespace | TokenKind::Comment => {}
            TokenKind::Punctuation if word == ";" && depth == 0 => {
                out.push(start..token.range.start);
                start = token.range.end;
                matched = 0;
                armed = body.after.is_empty();
                ended = false;
            }
            // Only keywords open or close a body.
            kind if kind != TokenKind::Keyword => {
                matched = 0;
                ended = false;
            }
            // `END IF` closes what opened nothing here, and `END CASE` is
            // over already.
            _ if ended && body.blocks.iter().any(|w| keyword(w)) => {
                depth += 1;
                ended = false;
            }
            _ if ended && !body.blocks.is_empty() && keyword("case") => ended = false,
            _ if depth > 0 => {
                let nests = !body.blocks.is_empty() && keyword("begin");
                ended = keyword("end");
                if keyword("case") || nests {
                    depth += 1;
                } else if ended {
                    depth -= 1;
                }
            }
            _ => {
                armed = armed || body.after.iter().any(|w| keyword(w));
                let opens = |n: usize| body.open.get(n).is_some_and(|w| keyword(w));
                matched = if !armed {
                    0
                } else if opens(matched) {
                    matched + 1
                } else {
                    usize::from(opens(0))
                };
                if matched > 0 && matched == body.open.len() {
                    depth = 1;
                    matched = 0;
                }
            }
        }
    }
    out.push(start..text.len());
    out
}

/// `range` without surrounding whitespace, or `None` if it holds nothing
/// but whitespace and comments.
fn trimmed(dialect: Dialect, text: &str, range: &Range<usize>) -> Option<Range<usize>> {
    let piece = text.get(range.clone())?;
    let real = tokens(dialect, piece)
        .any(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment));
    if !real {
        return None;
    }
    let start = range.start + (piece.len() - piece.trim_start().len());
    let end = range.start + piece.trim_end().len();
    Some(start..end)
}

/// Each statement in `text`, trimmed, without its semicolon. Pieces that are
/// only whitespace and comments are left out.
#[must_use]
pub fn statements(dialect: Dialect, text: &str) -> Vec<Range<usize>> {
    chunks(dialect, text)
        .iter()
        .filter_map(|c| trimmed(dialect, text, c))
        .collect()
}

/// Where a `;` is needed to end the text's last statement, so that more
/// added after it is a statement of its own: just after its last token
/// that isn't a comment. `None` when it ends in one already, or there is
/// no statement.
#[must_use]
pub fn unterminated(dialect: Dialect, text: &str) -> Option<usize> {
    let last = tokens(dialect, text)
        .filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment))
        .last()?;
    let ended = last.kind == TokenKind::Punctuation && text.get(last.range.clone()) == Some(";");
    (!ended).then_some(last.range.end)
}

/// The statement holding `offset`: the one it is inside, or, from the
/// blank space after a statement, the statement just before it.
#[must_use]
pub fn statement_at(dialect: Dialect, text: &str, offset: usize) -> Option<Range<usize>> {
    let pieces = chunks(dialect, text);
    let here = pieces
        .iter()
        .position(|c| c.start <= offset && offset <= c.end)
        .unwrap_or_else(|| pieces.len().saturating_sub(1));
    let real = |i: usize| pieces.get(i).and_then(|c| trimmed(dialect, text, c));
    if let Some(statement) = real(here)
        && offset >= statement.start
    {
        return Some(statement);
    }
    (0..here)
        .rev()
        .find_map(real)
        .or_else(|| (here..pieces.len()).find_map(real))
}

/// The raw piece (between semicolons) that `offset` is in. Right after a
/// semicolon is the next piece.
pub(crate) fn chunk_at(dialect: Dialect, text: &str, offset: usize) -> Range<usize> {
    let pieces = chunks(dialect, text);
    pieces
        .iter()
        .find(|c| c.start <= offset && offset <= c.end)
        .or_else(|| pieces.last())
        .cloned()
        .unwrap_or(0..text.len())
}

/// Whether `statement` changes the database's structure: it starts with
/// CREATE, ALTER, DROP or COMMENT, past any comments. A hint for when to read the
/// structure again.
#[must_use]
pub fn changes_structure(dialect: Dialect, statement: &str) -> bool {
    tokens(dialect, statement)
        .find(|token| token.kind == TokenKind::Keyword)
        .and_then(|token| statement.get(token.range))
        .is_some_and(|first| {
            ["create", "alter", "drop", "comment"]
                .iter()
                .any(|verb| first.eq_ignore_ascii_case(verb))
        })
}

/// Whether `statement` looks like it changes rows: it starts with INSERT,
/// UPDATE, DELETE, MERGE or REPLACE, or is a WITH holding one. Comments and strings
/// are skipped. A hint for what to offer, never a safety check: the server
/// decides what a statement is before anything runs.
#[must_use]
pub fn changes_rows(dialect: Dialect, statement: &str) -> bool {
    const VERBS: [&str; 4] = ["insert", "update", "delete", "merge"];
    let mut keywords = tokens(dialect, statement)
        .filter(|token| token.kind == TokenKind::Keyword)
        .filter_map(|token| statement.get(token.range));
    match keywords.next() {
        Some(first) if first.eq_ignore_ascii_case("with") => {
            keywords.any(|word| VERBS.iter().any(|verb| word.eq_ignore_ascii_case(verb)))
        }
        // `REPLACE INTO`; past the first word it is a function's name.
        Some(first) => {
            let mut verbs = VERBS.iter().chain(&["replace"]);
            verbs.any(|verb| first.eq_ignore_ascii_case(verb))
        }
        None => false,
    }
}
