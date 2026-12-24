//! What surrounds the cursor in a statement being typed: the clause it is
//! in, the tables in scope and their aliases, CTEs, and subquery levels.
//!
//! Forgiving by design: the SQL is usually incomplete while it is typed, so
//! nothing here requires it to parse; it reads the tokens it understands
//! and skips the rest.

use std::borrow::Cow;
use std::ops::Range;

use sequelizer_context::{Catalog, Table};

use crate::dialect::Rules;
use crate::keywords::Category;
use crate::lex::{Token, TokenKind};

/// A token that is not whitespace or a comment, with its name folded the
/// way the dialect folds it.
#[derive(Debug, Clone)]
pub(crate) struct Sig<'a> {
    pub kind: TokenKind,
    pub range: Range<usize>,
    pub text: &'a str,
    /// Unquoted names folded; quoted names unquoted, as written.
    pub name: Cow<'a, str>,
    category: Option<Category>,
}

impl<'a> Sig<'a> {
    pub fn new(rules: &Rules, text: &'a str, token: &Token) -> Self {
        let raw = text.get(token.range.clone()).unwrap_or("");
        let name = match token.kind {
            TokenKind::Identifier | TokenKind::Keyword => rules.fold(raw),
            TokenKind::QuotedIdentifier => unquote(rules, raw),
            _ => Cow::Borrowed(raw),
        };
        let category = if token.kind == TokenKind::Keyword {
            rules.keyword(raw)
        } else {
            None
        };
        Self {
            kind: token.kind,
            range: token.range.clone(),
            text: raw,
            name,
            category,
        }
    }

    pub fn is(&self, punctuation: &str) -> bool {
        matches!(self.kind, TokenKind::Punctuation | TokenKind::Operator)
            && self.text == punctuation
    }

    pub fn is_kw(&self, word: &str) -> bool {
        self.kind == TokenKind::Keyword && self.text.eq_ignore_ascii_case(word)
    }

    /// This token as a blank that starts at `start`, at its colon.
    pub fn into_blank(self, text: &'a str, start: usize) -> Self {
        let range = start..self.range.end;
        Self {
            kind: TokenKind::Parameter,
            text: text.get(range.clone()).unwrap_or_default(),
            range,
            ..self
        }
    }

    /// Can name a table or column: an identifier, a quoted name, or a
    /// keyword the dialect allows as a name (but not one that usually
    /// starts the next clause).
    pub fn is_name(&self) -> bool {
        match self.kind {
            TokenKind::Identifier | TokenKind::QuotedIdentifier => true,
            TokenKind::Keyword => {
                matches!(
                    self.category,
                    Some(Category::Unreserved | Category::ColumnName)
                ) && ![
                    "values",
                    "set",
                    "default",
                    "overriding",
                    "offset",
                    "with",
                    "do",
                    "begin",
                ]
                .iter()
                .any(|w| self.text.eq_ignore_ascii_case(w))
            }
            _ => false,
        }
    }
}

/// Calls `f` with `word` in ASCII lowercase, without allocating; words too
/// long to be a clause keyword are passed as "".
fn with_lower<R>(word: &str, f: impl FnOnce(&str) -> R) -> R {
    let mut buffer = [0_u8; 16];
    let fits = word.len() <= buffer.len();
    if fits {
        for (slot, b) in buffer.iter_mut().zip(word.bytes()) {
            *slot = b.to_ascii_lowercase();
        }
    }
    let lower = buffer
        .get(..word.len())
        .filter(|_| fits)
        .and_then(|b| std::str::from_utf8(b).ok())
        .unwrap_or("");
    f(lower)
}

/// A quoted name's text: `"My ""Table"""` → `My "Table"`, `[a b]` → `a b`;
/// also `U&"…"` and a name not closed yet.
pub(crate) fn unquote<'a>(rules: &Rules, raw: &'a str) -> Cow<'a, str> {
    let raw = raw
        .strip_prefix("U&")
        .or_else(|| raw.strip_prefix("u&"))
        .unwrap_or(raw);
    let Some(quote) = raw.as_bytes().first().and_then(|&b| rules.opening(b)) else {
        return Cow::Borrowed(raw);
    };
    let body = raw.get(1..).unwrap_or("");
    let close = char::from(quote.close);
    let mut doubled_seen = false;
    let mut end = body.len();
    let mut chars = body.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c != close {
            continue;
        }
        if quote.doubled && chars.peek().is_some_and(|&(_, n)| n == close) {
            doubled_seen = true;
            chars.next();
            continue;
        }
        end = i;
        break;
    }
    let inner = body.get(..end).unwrap_or(body);
    if doubled_seen {
        Cow::Owned(inner.replace(&format!("{close}{close}"), &close.to_string()))
    } else {
        Cow::Borrowed(inner)
    }
}

/// How a table reference was introduced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Via {
    From,
    Join,
    Update,
    Into,
}

/// A table, CTE, subquery or function in a FROM list (or UPDATE, INSERT
/// INTO, DELETE FROM).
#[derive(Debug, Clone)]
pub(crate) struct Ref<'a> {
    pub schema: Option<Cow<'a, str>>,
    pub table: Option<Cow<'a, str>>,
    pub alias: Option<Cow<'a, str>>,
    /// Known output columns, for subqueries and alias column lists.
    pub columns: Option<Vec<Cow<'a, str>>>,
    /// First and one-past-last token of the reference.
    pub tokens: Range<usize>,
    pub via: Via,
}

impl Ref<'_> {
    /// What the statement calls it: the alias, or the table's name.
    pub fn handle(&self) -> Option<&str> {
        self.alias.as_deref().or(self.table.as_deref())
    }
}

/// A `WITH name [(columns)] AS (…)`.
#[derive(Debug, Clone)]
pub(crate) struct Cte<'a> {
    pub name: Cow<'a, str>,
    pub columns: Vec<Cow<'a, str>>,
}

/// Where the cursor is, grammatically.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Clause {
    Start,
    Select,
    FromTarget,
    FromAfter,
    JoinTarget,
    JoinAfter,
    On,
    Where,
    GroupBy,
    Having,
    OrderBy,
    Limit,
    UpdateTarget,
    UpdateAfter,
    /// A column to set: right after `SET` or a comma in it.
    SetColumn,
    /// The value side of `SET col = …`.
    SetValue,
    IntoTarget,
    IntoAfter,
    InsertColumns,
    Values,
    Returning,
    Other,
}

/// The columns a resolved reference offers.
#[derive(Debug)]
pub(crate) enum Source<'a> {
    Table(&'a Table),
    Columns(Vec<Cow<'a, str>>),
    Unknown,
}

/// A statement's tokens, with each parenthesis matched.
#[derive(Debug)]
pub(crate) struct Statement<'a> {
    pub sigs: Vec<Sig<'a>>,
    pairs: Vec<Option<usize>>,
    catalog: &'a Catalog,
    search_path: &'a [&'a str],
    rules: &'static Rules,
}

impl<'a> Statement<'a> {
    pub fn new(
        rules: &'static Rules,
        sigs: Vec<Sig<'a>>,
        catalog: &'a Catalog,
        search_path: &'a [&'a str],
    ) -> Self {
        let mut pairs = vec![None; sigs.len()];
        let mut open = Vec::new();
        for (i, sig) in sigs.iter().enumerate() {
            if sig.is("(") {
                open.push(i);
            } else if sig.is(")")
                && let Some(o) = open.pop()
            {
                if let Some(slot) = pairs.get_mut(o) {
                    *slot = Some(i);
                }
                if let Some(slot) = pairs.get_mut(i) {
                    *slot = Some(o);
                }
            }
        }
        Self {
            sigs,
            pairs,
            catalog,
            search_path,
            rules,
        }
    }

    pub const fn search_path(&self) -> &'a [&'a str] {
        self.search_path
    }

    pub const fn rules(&self) -> &'static Rules {
        self.rules
    }

    pub const fn catalog(&self) -> &'a Catalog {
        self.catalog
    }

    pub fn sig(&self, i: usize) -> Option<&Sig<'a>> {
        self.sigs.get(i)
    }

    fn is(&self, i: usize, punctuation: &str) -> bool {
        self.sig(i).is_some_and(|s| s.is(punctuation))
    }

    fn is_kw(&self, i: usize, word: &str) -> bool {
        self.sig(i).is_some_and(|s| s.is_kw(word))
    }

    fn is_name(&self, i: usize) -> bool {
        self.sig(i).is_some_and(Sig::is_name)
    }

    fn name(&self, i: usize) -> Option<Cow<'a, str>> {
        // A copy of the folded name: cheap, and usually a borrow.
        self.sig(i).map(|s| s.name.clone())
    }

    /// The `)` matching the `(` at `i`, or the end if it is not closed yet.
    fn close(&self, i: usize, end: usize) -> usize {
        self.pairs.get(i).copied().flatten().unwrap_or(end).min(end)
    }

    /// Token indices in `range` at its own depth: a nested `( … )` yields
    /// only its `(`.
    pub fn level(&self, range: Range<usize>) -> Vec<usize> {
        let mut out = Vec::new();
        let mut i = range.start;
        while i < range.end {
            out.push(i);
            if self.is(i, "(") {
                i = self.close(i, range.end);
            }
            i += 1;
        }
        out
    }

    /// Whether the parenthesis at `p` opens a query.
    pub fn is_query_paren(&self, p: usize) -> bool {
        self.is(p, "(")
            && ["select", "with", "values", "table"]
                .iter()
                .any(|w| self.is_kw(p + 1, w))
    }

    /// The `(` that enclose token position `at`, outermost first.
    pub fn enclosing(&self, at: usize) -> Vec<usize> {
        let mut open = Vec::new();
        for (i, sig) in self.sigs.iter().enumerate().take(at) {
            if sig.is("(") {
                open.push(i);
            } else if sig.is(")") {
                open.pop();
            }
        }
        open
    }

    /// The query levels around `at`, outermost (the statement) first.
    pub fn levels(&self, at: usize) -> Vec<Range<usize>> {
        let end = self.sigs.len();
        std::iter::once(0..end)
            .chain(
                self.enclosing(at)
                    .into_iter()
                    .filter(|&p| self.is_query_paren(p))
                    .map(|p| p + 1..self.close(p, end)),
            )
            .collect()
    }

    /// The CTEs a `WITH` at the start of `range` defines.
    pub fn ctes(&self, range: &Range<usize>, outer: &[Cte<'a>]) -> Vec<Cte<'a>> {
        let mut out: Vec<Cte<'a>> = Vec::new();
        if !self.is_kw(range.start, "with") {
            return out;
        }
        let mut i = range.start + 1;
        if self.is_kw(i, "recursive") {
            i += 1;
        }
        while i < range.end && self.is_name(i) {
            let Some(name) = self.name(i) else { break };
            i += 1;
            let declared = if self.is(i, "(") {
                let close = self.close(i, range.end);
                let names = self.names_between(i + 1..close);
                i = close + 1;
                Some(names)
            } else {
                None
            };
            if !self.is_kw(i, "as") {
                break;
            }
            i += 1;
            while self.is_kw(i, "not") || self.is_kw(i, "materialized") {
                i += 1;
            }
            if !self.is(i, "(") {
                break;
            }
            let close = self.close(i, range.end);
            let columns = declared.unwrap_or_else(|| {
                let visible: Vec<Cte<'a>> = outer.iter().chain(&out).cloned().collect();
                self.output_columns(i + 1..close, &visible)
            });
            out.push(Cte { name, columns });
            i = close + 1;
            if !self.is(i, ",") {
                break;
            }
            i += 1;
        }
        out
    }

    fn names_between(&self, range: Range<usize>) -> Vec<Cow<'a, str>> {
        self.level(range)
            .into_iter()
            .filter(|&i| self.is_name(i))
            .filter_map(|i| self.name(i))
            .collect()
    }

    /// The tables referenced at the level `range`.
    pub fn refs(&self, range: &Range<usize>, ctes: &[Cte<'a>]) -> Vec<Ref<'a>> {
        let level = self.level(range.clone());
        let mut out = Vec::new();
        let mut from_list = false;
        let mut skip_until = 0;
        for &i in &level {
            if i < skip_until {
                continue;
            }
            let via = match self.sig(i) {
                Some(s) if s.is_kw("from") => Some(Via::From),
                Some(s) if s.is_kw("join") => Some(Via::Join),
                Some(s) if s.is_kw("update") && !self.is_kw(i.wrapping_sub(1), "do") => {
                    Some(Via::Update)
                }
                Some(s) if s.is_kw("into") => Some(Via::Into),
                Some(s) if s.is_kw("using") && !self.is(i + 1, "(") => Some(Via::From),
                Some(s) if s.is(",") && from_list => Some(Via::From),
                _ => None,
            };
            if let Some(via) = via {
                from_list = matches!(via, Via::From | Via::Join);
                if let Some(r) = self.parse_ref(i + 1, range.end, via, ctes) {
                    skip_until = r.tokens.end;
                    out.push(r);
                }
            } else if self.sig(i).is_some_and(|s| {
                [
                    "where",
                    "group",
                    "having",
                    "order",
                    "limit",
                    "offset",
                    "window",
                    "union",
                    "except",
                    "intersect",
                    "returning",
                    "set",
                    "on",
                    "values",
                    "select",
                ]
                .iter()
                .any(|w| s.is_kw(w))
            }) {
                from_list = false;
            }
        }
        out
    }

    fn parse_ref(&self, start: usize, end: usize, via: Via, ctes: &[Cte<'a>]) -> Option<Ref<'a>> {
        let mut i = start;
        loop {
            if self.is_kw(i, "only") || self.is_kw(i, "lateral") {
                i += 1;
            } else if self.is_kw(i, "or") && via == Via::Update {
                // SQLite's `UPDATE OR IGNORE t`.
                i += 2;
            } else {
                break;
            }
        }
        if i >= end {
            return None;
        }
        let mut found = Ref {
            schema: None,
            table: None,
            alias: None,
            columns: None,
            tokens: start..start,
            via,
        };
        if self.is(i, "(") {
            let close = self.close(i, end);
            found.columns = Some(self.output_columns(i + 1..close, ctes));
            i = close + 1;
        } else if self.is_name(i) {
            let mut parts = vec![self.name(i)?];
            i += 1;
            while self.is(i, ".") && self.is_name(i + 1) {
                parts.push(self.name(i + 1)?);
                i += 2;
            }
            let table = parts.pop();
            found.schema = parts.pop();
            found.table = table;
            if via != Via::Into && self.is(i, "(") {
                // A function in FROM: its columns are not known.
                found.columns = Some(Vec::new());
                i = self.close(i, end) + 1;
            }
            if self.is(i, "*") {
                i += 1;
            }
        } else {
            return None;
        }
        if self.is_kw(i, "as") && self.is_name(i + 1) {
            found.alias = self.name(i + 1);
            i += 2;
        } else if self.is_name(i) && !self.is_kw(i, "as") {
            found.alias = self.name(i);
            i += 1;
        }
        if found.alias.is_some() && via != Via::Into && self.is(i, "(") {
            let close = self.close(i, end);
            found.columns = Some(self.names_between(i + 1..close));
            i = close + 1;
        }
        found.tokens = start..i.min(end);
        Some(found)
    }

    /// The names a query's rows have, as well as can be told without
    /// running it.
    pub fn output_columns(&self, body: Range<usize>, ctes: &[Cte<'a>]) -> Vec<Cow<'a, str>> {
        let level = self.level(body.clone());
        let inner_ctes: Vec<Cte<'a>> = ctes.iter().cloned().chain(self.ctes(&body, ctes)).collect();
        let Some(select) = level.iter().position(|&i| self.is_kw(i, "select")) else {
            return Vec::new();
        };
        let mut items: Vec<Vec<usize>> = vec![Vec::new()];
        for &i in level.iter().skip(select + 1) {
            if [
                "from",
                "where",
                "group",
                "having",
                "order",
                "limit",
                "offset",
                "union",
                "except",
                "intersect",
                "window",
                "into",
            ]
            .iter()
            .any(|w| self.is_kw(i, w))
            {
                break;
            }
            if self.is(i, ",") {
                items.push(Vec::new());
            } else if (!(self.is_kw(i, "distinct") || self.is_kw(i, "all"))
                || items.iter().any(|it| !it.is_empty()))
                && let Some(last) = items.last_mut()
            {
                last.push(i);
            }
        }
        let refs = self.refs(&body, &inner_ctes);
        items
            .iter()
            .flat_map(|item| self.item_names(item, &refs, &inner_ctes))
            .collect()
    }

    fn item_names(&self, item: &[usize], refs: &[Ref<'a>], ctes: &[Cte<'a>]) -> Vec<Cow<'a, str>> {
        let n = item.len();
        let at = |k: usize| item.get(k).copied();
        let last = n.checked_sub(1).and_then(at);
        let before = n.checked_sub(2).and_then(at);
        let Some(last) = last else { return Vec::new() };
        if before.is_some_and(|b| self.is_kw(b, "as"))
            || (n >= 2
                && self.is_name(last)
                && before.is_some_and(|b| {
                    !self.is(b, ".") && self.sig(b).is_some_and(|s| s.kind != TokenKind::Operator)
                }))
        {
            return self.name(last).into_iter().collect();
        }
        if self.is(last, "*") {
            let wanted = if n >= 3 {
                at(0).and_then(|q| self.name(q))
            } else {
                None
            };
            return refs
                .iter()
                .filter(|r| {
                    wanted
                        .as_ref()
                        .is_none_or(|w| r.handle().is_some_and(|h| self.rules.same(h, w)))
                })
                .flat_map(|r| self.columns_of(r, ctes))
                .collect();
        }
        if self.is_name(last) {
            return self.name(last).into_iter().collect();
        }
        if n == 2 && self.is(last, "(") && at(0).is_some_and(|f| self.is_name(f)) {
            return at(0).and_then(|f| self.name(f)).into_iter().collect();
        }
        Vec::new()
    }

    fn columns_of(&self, r: &Ref<'a>, ctes: &[Cte<'a>]) -> Vec<Cow<'a, str>> {
        match self.resolve(r, ctes) {
            Source::Table(t) => t.columns.iter().map(|c| Cow::Borrowed(&*c.name)).collect(),
            Source::Columns(c) => c,
            Source::Unknown => Vec::new(),
        }
    }

    /// What a reference's columns are.
    pub fn resolve(&self, r: &Ref<'a>, ctes: &[Cte<'a>]) -> Source<'a> {
        if let Some(columns) = &r.columns {
            // Subquery and alias column names; a few short names.
            return Source::Columns(columns.clone());
        }
        let Some(table) = r.table.as_deref() else {
            return Source::Unknown;
        };
        if r.schema.is_none()
            && let Some(cte) = ctes.iter().rev().find(|c| self.rules.same(&c.name, table))
        {
            // The CTE's column names, shared with each reference to it.
            return Source::Columns(cte.columns.clone());
        }
        self.table(r.schema.as_deref(), table)
            .map_or(Source::Unknown, Source::Table)
    }

    /// A catalog table by name, looked up along the search path when no
    /// schema is given.
    pub fn table(&self, schema: Option<&str>, table: &str) -> Option<&'a Table> {
        find(self.rules, self.catalog, self.search_path, schema, table)
    }

    /// The clause the cursor is in at `level`, reading the level's tokens
    /// before position `at`.
    pub fn clause(&self, level: &Range<usize>, at: usize) -> Clause {
        self.level(level.start..at.min(level.end))
            .into_iter()
            .filter_map(|i| self.sig(i))
            .fold(Clause::Start, step)
    }
}

/// The clause after reading `sig` in clause `clause`.
fn step(clause: Clause, sig: &Sig<'_>) -> Clause {
    if sig.kind == TokenKind::Keyword
        && let Some(next) = with_lower(sig.text, |word| keyword_step(clause, word))
    {
        return next;
    }
    match (clause, sig.text) {
        (Clause::FromAfter | Clause::JoinAfter, ",") => Clause::FromTarget,
        (Clause::SetColumn | Clause::SetValue, ",") => Clause::SetColumn,
        (Clause::SetColumn, "=") => Clause::SetValue,
        (Clause::FromTarget, _) => Clause::FromAfter,
        (Clause::JoinTarget, _) => Clause::JoinAfter,
        (Clause::UpdateTarget, _) => Clause::UpdateAfter,
        (Clause::IntoTarget, _) => Clause::IntoAfter,
        (Clause::Start, _) => Clause::Other,
        (other, _) => other,
    }
}

/// Keywords that move to a clause, whatever came before (mostly).
fn keyword_step(clause: Clause, word: &str) -> Option<Clause> {
    Some(match word {
        "select" => Clause::Select,
        "join" => Clause::JoinTarget,
        "using" if clause == Clause::JoinAfter => Clause::On,
        "from" | "using" => Clause::FromTarget,
        "on" => Clause::On,
        "where" => Clause::Where,
        "group" => Clause::GroupBy,
        "having" => Clause::Having,
        "order" => Clause::OrderBy,
        "limit" | "offset" | "fetch" => Clause::Limit,
        "update" => Clause::UpdateTarget,
        "set" => Clause::SetColumn,
        "into" => Clause::IntoTarget,
        "values" => Clause::Values,
        "returning" => Clause::Returning,
        "union" | "intersect" | "except" => Clause::Start,
        "insert" | "delete" | "with" | "explain" | "analyze" | "verbose"
            if clause == Clause::Start =>
        {
            Clause::Start
        }
        "only" | "lateral" if matches!(clause, Clause::FromTarget | Clause::JoinTarget) => clause,
        "or" | "ignore" | "replace" | "abort" | "fail" | "rollback"
            if clause == Clause::UpdateTarget =>
        {
            clause
        }
        _ => return None,
    })
}

/// The catalog table named exactly `schema.table`: a binary search, as the
/// catalog is sorted.
pub(crate) fn find_exact<'c>(catalog: &'c Catalog, schema: &str, table: &str) -> Option<&'c Table> {
    let tables = catalog.tables();
    tables
        .binary_search_by(|t| (&*t.name.schema, &*t.name.table).cmp(&(schema, table)))
        .ok()
        .and_then(|i| tables.get(i))
}

/// A catalog table by name, without allocating: the catalog is sorted, so
/// an exact name is a binary search. A name that matches only the
/// dialect's way (any case, for SQLite) falls back to a scan.
pub(crate) fn find<'c>(
    rules: &Rules,
    catalog: &'c Catalog,
    search_path: &[&str],
    schema: Option<&str>,
    table: &str,
) -> Option<&'c Table> {
    let tables = catalog.tables();
    let lookup = |schema: &str| {
        find_exact(catalog, schema, table).or_else(|| {
            tables
                .iter()
                .find(|t| rules.same(&t.name.schema, schema) && rules.same(&t.name.table, table))
        })
    };
    match schema {
        Some(schema) => lookup(schema),
        None => search_path.iter().find_map(|s| lookup(s)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Dialect;
    use crate::dialect::rules;

    #[test]
    fn unquote_handles_doubled_closers_at_the_end() {
        let pg = rules(Dialect::Postgres);
        assert_eq!(unquote(pg, "\"My \"\"Table\"\"\""), "My \"Table\"");
        assert_eq!(unquote(pg, "\"open"), "open");
        assert_eq!(unquote(pg, "U&\"x\""), "x");
        let lite = rules(Dialect::Sqlite);
        assert_eq!(unquote(lite, "[a b]"), "a b");
        assert_eq!(unquote(lite, "`a``b`"), "a`b");
        assert_eq!(unquote(lite, "[a]]"), "a");
    }

    #[test]
    fn lowercasing_for_keyword_matching_needs_no_allocation() {
        assert!(with_lower("SELECT", |w| w == "select"));
        assert!(with_lower("an_extremely_long_word", str::is_empty));
    }
}
