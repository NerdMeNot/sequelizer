//! Completions at the cursor, ranked: what matches what was typed best,
//! then what fits where the cursor is, then what is used most.

use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::HashMap;
use std::ops::Range;

use sequelizer_context::{Catalog, Name, Table, TableKind};

use crate::Dialect;
use crate::dialect::{Rules, rules};
use crate::lex::{LineState, TokenKind, tokens};
use crate::scope::{Clause, Cte, Ref, Sig, Source, Statement, Via, find_exact, unquote};
use crate::split::chunk_at;

/// What to offer at the cursor, and the text a choice replaces.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Completions {
    pub replace: Range<usize>,
    pub items: Vec<Completion>,
}

/// One choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    pub label: Box<str>,
    pub kind: CompletionKind,
    pub detail: Option<Box<str>>,
    pub insert: Box<str>,
    /// The catalog's table, for one that is a table, so what else is known
    /// of it can be shown.
    pub table: Option<Name>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompletionKind {
    Table,
    View,
    Column,
    Schema,
    Function,
    Keyword,
    /// A whole join (`customers c ON c.id = o.customer_id`) or join condition.
    Join,
    Alias,
    Snippet,
}

/// What `table` is offered as.
const fn kind_of(table: &Table) -> CompletionKind {
    match table.kind {
        TableKind::Table => CompletionKind::Table,
        TableKind::View | TableKind::Kept => CompletionKind::View,
    }
}

// How well a choice fits where the cursor is; higher first.
const W_JOIN: u32 = 90;
const W_LEAD_KEYWORD: u32 = 85;
const W_RELATED: u32 = 80;
const W_CTE: u32 = 75;
const W_COLUMN: u32 = 70;
const W_TABLE: u32 = 65;
const W_TABLE_ELSEWHERE: u32 = 60;
const W_SCHEMA: u32 = 55;
const W_ALIAS: u32 = 52;
const W_OUTER_COLUMN: u32 = 50;
const W_FUNCTION: u32 = 40;
const W_KEYWORD: u32 = 30;

/// Completions at `offset` in `text`, at most `limit`, using `catalog` and
/// resolving unqualified names along `search_path`.
#[must_use]
pub fn complete(
    dialect: Dialect,
    text: &str,
    offset: usize,
    catalog: &Catalog,
    search_path: &[&str],
    limit: usize,
) -> Completions {
    let rules = rules(dialect);
    let offset = floor_boundary(text, offset);
    // The statement around the cursor. It starts after a top-level `;`,
    // where nothing is open, so the cursor's word is lexed from there.
    let chunk = chunk_at(dialect, text, offset);
    let Some(word) = Word::at(dialect, text, chunk.start, offset) else {
        return Completions {
            replace: offset..offset,
            items: Vec::new(),
        };
    };
    let piece = text.get(chunk.clone()).unwrap_or("");
    let sigs: Vec<Sig<'_>> = tokens(dialect, piece)
        .filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment))
        .map(|t| {
            let mut sig = Sig::new(rules, piece, &t);
            sig.range = sig.range.start + chunk.start..sig.range.end + chunk.start;
            sig
        })
        .collect();
    let statement = Statement::new(rules, sigs, catalog, search_path);
    let mut builder = Builder::new(&word, &statement);
    builder.fill(&statement, &word);
    Completions {
        replace: word.replace.clone(),
        items: builder.finish(limit),
    }
}

fn floor_boundary(text: &str, offset: usize) -> usize {
    (0..=offset.min(text.len()))
        .rev()
        .find(|&i| text.is_char_boundary(i))
        .unwrap_or(0)
}

/// The partial word at the cursor.
#[derive(Debug)]
struct Word {
    /// Where the word starts (the cursor, if nothing is typed).
    start: usize,
    /// What was typed, folded for matching.
    prefix: String,
    /// What was typed, as typed, for matching its case.
    typed: String,
    replace: Range<usize>,
}

impl Word {
    /// `None` inside a string, comment or number: nothing to offer there.
    /// `from` must be a point where nothing is open (a statement start).
    fn at(dialect: Dialect, text: &str, from: usize, offset: usize) -> Option<Self> {
        let before = text.get(from..offset)?;
        let mut lexed = tokens(dialect, before);
        let last = lexed.by_ref().last();
        let state = lexed.state().clone();
        let touching = last.filter(|t| from + t.range.end == offset);
        let (start, typed) = match (&state, &touching) {
            (LineState::QuotedIdentifier | LineState::QuotedName { .. }, Some(t)) => {
                let raw = before.get(t.range.clone()).unwrap_or("");
                // What was typed inside the quotes, for matching.
                (
                    from + t.range.start,
                    unquote(rules(dialect), raw).into_owned(),
                )
            }
            (LineState::Normal, Some(t)) => match t.kind {
                TokenKind::Identifier | TokenKind::Keyword => (
                    from + t.range.start,
                    before.get(t.range.clone()).unwrap_or("").to_owned(),
                ),
                TokenKind::String | TokenKind::Number | TokenKind::Parameter => return None,
                TokenKind::Comment
                    if before
                        .get(t.range.clone())
                        .is_some_and(|c| !c.starts_with("/*")) =>
                {
                    return None;
                }
                _ => (offset, String::new()),
            },
            (LineState::Normal, None) => (offset, String::new()),
            _ => return None,
        };
        let end = if start < offset {
            text.get(start..)
                .and_then(|rest| tokens(dialect, rest).next())
                .map_or(offset, |t| start + t.range.end)
                .max(offset)
        } else {
            offset
        };
        Some(Self {
            start,
            prefix: typed.to_lowercase(),
            typed,
            replace: start..end,
        })
    }
}

/// How well `key` matches what was typed: exact, prefix, word parts,
/// contained, scattered; `None` if not at all.
fn score(prefix: &str, key: &str) -> Option<u8> {
    if prefix.is_empty() {
        return Some(1);
    }
    let key_folded = lower(key);
    let key = key_folded.as_ref();
    if key == prefix {
        Some(6)
    } else if key.starts_with(prefix) {
        Some(5)
    } else if parts_match(
        prefix.as_bytes(),
        &key.split('_').filter(|p| !p.is_empty()).collect::<Vec<_>>(),
    ) {
        Some(4)
    } else if key.contains(prefix) {
        Some(3)
    } else if scattered(prefix, key) {
        Some(2)
    } else {
        None
    }
}

/// `cid` matches `customer_id` (c-ustomer, id), `oi` matches `order_items`.
fn parts_match(prefix: &[u8], parts: &[&str]) -> bool {
    if prefix.is_empty() {
        return true;
    }
    parts.iter().enumerate().any(|(n, part)| {
        let common = part
            .bytes()
            .zip(prefix.iter())
            .take_while(|(a, b)| a == *b)
            .count();
        (1..=common).rev().any(|k| {
            prefix
                .get(k..)
                .zip(parts.get(n + 1..))
                .is_some_and(|(rest, later)| parts_match(rest, later))
        })
    })
}

fn scattered(prefix: &str, key: &str) -> bool {
    let mut letters = key.chars();
    prefix.chars().all(|c| letters.any(|k| k == c))
}

/// Lowercase for matching what was typed, borrowing when already lowercase.
fn lower(key: &str) -> Cow<'_, str> {
    if key.bytes().any(|b| b.is_ascii_uppercase()) {
        Cow::Owned(key.to_ascii_lowercase())
    } else {
        Cow::Borrowed(key)
    }
}

/// A name as PostgreSQL must see it written: quoted when folding would
/// change it, or when it is a keyword that cannot be a name.
#[must_use]
pub fn quote_name(name: &str) -> Cow<'_, str> {
    quote_name_in(Dialect::Postgres, name)
}

/// A name as `dialect` must see it written: quoted (in the dialect's first
/// quote style) when folding would change it, when it holds other
/// characters, or when it is a keyword that cannot be a name.
#[must_use]
pub fn quote_name_in(dialect: Dialect, name: &str) -> Cow<'_, str> {
    rules(dialect).quote_name(name)
}

/// Whether `schema` stands for nothing `dialect` would know: its home,
/// where that is only what Sequelizer calls the connection's database.
pub(crate) fn is_left_out(dialect: Dialect, schema: &str) -> bool {
    !rules(dialect).writes.home && schema == dialect.home_schema()
}

/// A table as `dialect` must see it written: with its schema, but where
/// that is only what Sequelizer calls the connection's database.
#[must_use]
pub fn path_in(dialect: Dialect, table: &Name) -> String {
    let name = quote_name_in(dialect, &table.table);
    if is_left_out(dialect, &table.schema) {
        name.into_owned()
    } else {
        format!("{}.{name}", quote_name_in(dialect, &table.schema))
    }
}

#[derive(Debug)]
struct Scored {
    score: u8,
    weight: u32,
    uses: u32,
    item: Completion,
}

#[derive(Debug)]
struct Builder {
    rules: &'static Rules,
    prefix: String,
    lower: bool,
    out: Vec<Scored>,
}

impl Builder {
    fn new(word: &Word, statement: &Statement<'_>) -> Self {
        let lower = word.typed.chars().find(|c| c.is_alphabetic()).map_or_else(
            || {
                statement
                    .sigs
                    .iter()
                    .find(|s| s.kind == TokenKind::Keyword)
                    .is_some_and(|s| s.text.chars().any(|c| c.is_ascii_lowercase()))
            },
            char::is_lowercase,
        );
        Self {
            rules: statement.rules(),
            prefix: word.prefix.clone(),
            lower,
            out: Vec::new(),
        }
    }

    /// Adds a choice if `key` matches what was typed; `make` runs only then.
    fn offer(&mut self, key: &str, weight: u32, uses: u32, make: impl FnOnce() -> Completion) {
        if let Some(score) = score(&self.prefix, key) {
            self.out.push(Scored {
                score,
                weight,
                uses,
                item: make(),
            });
        }
    }

    fn keyword(&mut self, phrase: &str, weight: u32) {
        let lower = self.lower;
        self.offer(phrase, weight, 0, || {
            let label: Box<str> = if lower {
                phrase.to_ascii_lowercase().into()
            } else {
                phrase.to_ascii_uppercase().into()
            };
            Completion {
                insert: label.clone(),
                label,
                kind: CompletionKind::Keyword,
                detail: None,
                table: None,
            }
        });
    }

    fn keywords(&mut self, phrases: &[&str], weight: u32) {
        for phrase in phrases {
            self.keyword(phrase, weight);
        }
    }

    fn finish(self, limit: usize) -> Vec<Completion> {
        let mut out = self.out;
        out.sort_by(|a, b| {
            (
                Reverse(a.score),
                Reverse(a.weight),
                Reverse(a.uses),
                &a.item.label,
            )
                .cmp(&(
                    Reverse(b.score),
                    Reverse(b.weight),
                    Reverse(b.uses),
                    &b.item.label,
                ))
        });
        out.into_iter().take(limit).map(|s| s.item).collect()
    }

    fn fill(&mut self, statement: &Statement<'_>, word: &Word) {
        let cursor = statement
            .sigs
            .iter()
            .take_while(|s| s.range.end <= word.start)
            .count();
        let (qualifier, at) = qualifier(statement, cursor, word.start);
        let levels = statement.levels(at);
        let mut ctes: Vec<Cte<'_>> = Vec::new();
        let mut scopes: Vec<Vec<Ref<'_>>> = Vec::new();
        for level in &levels {
            let defined = statement.ctes(level, &ctes);
            ctes.extend(defined);
            scopes.push(statement.refs(level, &ctes));
        }
        let Some(level) = levels.last() else { return };
        let inner = statement
            .enclosing(at)
            .last()
            .copied()
            .filter(|&p| p >= level.start && !statement.is_query_paren(p));
        let clause = match inner {
            Some(p)
                if statement
                    .sig(p.wrapping_sub(1))
                    .is_some_and(|s| s.is_kw("as"))
                    && at == p + 1 =>
            {
                Clause::Start
            }
            Some(p) => {
                let outside = statement.clause(level, p);
                let into = scopes
                    .last()
                    .and_then(|refs| refs.iter().find(|r| r.via == Via::Into))
                    .is_some_and(|r| r.tokens.end == p || r.tokens.end == p + 1);
                if outside == Clause::IntoAfter && into {
                    Clause::InsertColumns
                } else {
                    outside
                }
            }
            None => statement.clause(level, at),
        };
        let current: &[Ref<'_>] = scopes.last().map_or(&[], Vec::as_slice);
        let outer: Vec<&Ref<'_>> = scopes.iter().rev().skip(1).flatten().collect();
        let scope = Scope {
            statement,
            current,
            outer: &outer,
            ctes: &ctes,
        };
        if !qualifier.is_empty() {
            scope.qualified(self, &qualifier, clause, at);
            return;
        }
        match clause {
            Clause::Start => self.keywords(self.rules.phrases.start, W_LEAD_KEYWORD),
            Clause::FromTarget | Clause::UpdateTarget | Clause::IntoTarget => {
                scope.tables(self, false);
            }
            Clause::JoinTarget => scope.tables(self, true),
            Clause::FromAfter => self.keywords(self.rules.phrases.after_from, W_LEAD_KEYWORD),
            Clause::JoinAfter => {
                self.keywords(&["on", "using"], W_LEAD_KEYWORD + 2);
                self.keywords(self.rules.phrases.after_from, W_LEAD_KEYWORD);
            }
            Clause::UpdateAfter => self.keywords(&["set", "as"], W_LEAD_KEYWORD),
            Clause::IntoAfter => self.keywords(self.rules.phrases.after_into, W_LEAD_KEYWORD),
            Clause::InsertColumns => scope.target_columns(self, Via::Into, at),
            Clause::SetColumn => scope.target_columns(self, Via::Update, at),
            Clause::On => {
                scope.join_conditions(self, at);
                scope.expression(self, self.rules.phrases.expression);
            }
            Clause::Select => scope.expression(self, self.rules.phrases.select),
            Clause::Where | Clause::Having => scope.expression(self, self.rules.phrases.expression),
            Clause::GroupBy => scope.expression(self, self.rules.phrases.group),
            Clause::OrderBy => scope.expression(self, self.rules.phrases.order),
            Clause::Limit => self.keywords(self.rules.phrases.limit, W_KEYWORD),
            Clause::SetValue | Clause::Values | Clause::Returning | Clause::Other => {
                scope.expression(self, self.rules.phrases.expression);
            }
        }
    }
}

/// `a.b.|`: the names before the cursor's dots, and where they start.
fn qualifier<'a>(
    statement: &Statement<'a>,
    cursor: usize,
    word_start: usize,
) -> (Vec<Cow<'a, str>>, usize) {
    let mut names = Vec::new();
    let mut at = cursor;
    let mut join_point = word_start;
    while let (Some(dot), Some(name)) = (
        at.checked_sub(1).and_then(|i| statement.sig(i)),
        at.checked_sub(2).and_then(|i| statement.sig(i)),
    ) {
        if !(dot.is(".")
            && dot.range.end == join_point
            && name.is_name()
            && name.range.end == dot.range.start)
        {
            break;
        }
        // The folded name, usually a borrow of the statement's text.
        names.insert(0, name.name.clone());
        join_point = name.range.start;
        at -= 2;
    }
    (names, at)
}

/// The tables visible at the cursor.
struct Scope<'s, 'a> {
    statement: &'s Statement<'a>,
    current: &'s [Ref<'a>],
    outer: &'s [&'s Ref<'a>],
    ctes: &'s [Cte<'a>],
}

impl<'a> Scope<'_, 'a> {
    const fn rules(&self) -> &'static Rules {
        self.statement.rules()
    }

    /// Display name for a table: bare when on the search path.
    fn table_label(&self, table: &Table, in_path: bool) -> (String, String) {
        let name = &table.name;
        if in_path {
            (
                name.table.to_string(),
                self.rules().quote_name(&name.table).into_owned(),
            )
        } else {
            (
                format!("{}.{}", name.schema, name.table),
                format!(
                    "{}.{}",
                    self.rules().quote_name(&name.schema),
                    self.rules().quote_name(&name.table)
                ),
            )
        }
    }

    fn tables(&self, out: &mut Builder, joining: bool) {
        for cte in self.ctes {
            out.offer(&cte.name, W_CTE, 0, || Completion {
                label: cte.name.as_ref().into(),
                kind: CompletionKind::Table,
                detail: Some("CTE".into()),
                insert: self.rules().quote_name(&cte.name).into(),
                table: None,
            });
        }
        let related: Vec<&Table> = if joining { self.related() } else { Vec::new() };
        if joining {
            self.join_items(out, &related);
        }
        let catalog = self.catalog();
        let mut schemas: Vec<&str> = Vec::new();
        for table in catalog.readable() {
            let in_path = self.visible(table);
            let weight = if related.iter().any(|r| r.name == table.name) {
                W_RELATED
            } else if in_path {
                W_TABLE
            } else {
                W_TABLE_ELSEWHERE
            };
            out.offer(&table.name.table, weight, table.uses, || {
                let (label, insert) = self.table_label(table, in_path);
                Completion {
                    label: label.into(),
                    kind: kind_of(table),
                    detail: table.comment.clone(),
                    insert: insert.into(),
                    // The choice outlives the catalog it came from.
                    table: Some(table.name.clone()),
                }
            });
            if schemas.last() != Some(&&*table.name.schema) {
                schemas.push(&table.name.schema);
            }
        }
        schemas.sort_unstable();
        schemas.dedup();
        for schema in schemas {
            out.offer(schema, W_SCHEMA, 0, || Completion {
                label: schema.into(),
                kind: CompletionKind::Schema,
                detail: Some("schema".into()),
                insert: format!("{}.", self.rules().quote_name(schema)).into(),
                table: None,
            });
        }
        out.keywords(self.rules().phrases.table_modifiers, W_KEYWORD - 10);
    }

    fn catalog(&self) -> &'a Catalog {
        self.statement.catalog()
    }

    /// Whether an unqualified name finds this table first.
    fn visible(&self, table: &Table) -> bool {
        // Its schema is on the search path, and no earlier schema there has
        // a table of the same name. Exact lookups only: this runs for every
        // table in the catalog.
        let path = self.statement.search_path();
        let name = &table.name;
        path.iter()
            .position(|s| self.rules().same(s, &name.schema))
            .is_some_and(|k| {
                path.iter()
                    .take(k)
                    .all(|s| find_exact(self.catalog(), s, &name.table).is_none())
            })
    }

    /// Tables in scope that are in the catalog, with their handle.
    fn scope_tables(&self) -> Vec<(&'a Table, &str)> {
        self.current
            .iter()
            .filter_map(|r| match self.statement.resolve(r, self.ctes) {
                Source::Table(t) => r.handle().map(|h| (t, h)),
                _ => None,
            })
            .collect()
    }

    /// Catalog tables linked by a foreign key to a table in scope.
    fn related(&self) -> Vec<&'a Table> {
        let scope = self.scope_tables();
        let mut out: Vec<&'a Table> = self
            .catalog()
            .tables()
            .iter()
            .filter(|t| {
                scope.iter().any(|(s, _)| {
                    t.references.iter().any(|r| r.target == s.name)
                        || s.references.iter().any(|r| r.target == t.name)
                })
            })
            .collect();
        out.dedup_by(|a, b| a.name == b.name);
        out
    }

    /// `customers c ON c.id = o.customer_id`, one per foreign key.
    fn join_items(&self, out: &mut Builder, related: &[&'a Table]) {
        let scope = self.scope_tables();
        let taken: Vec<String> = self
            .current
            .iter()
            .flat_map(|r| [r.alias.as_deref(), r.table.as_deref()])
            .flatten()
            .map(str::to_owned)
            .collect();
        for table in related {
            let alias = new_alias(self.rules(), &table.name.table, &taken);
            for (other, handle) in &scope {
                for condition in conditions(self.rules(), table, &alias, other, handle) {
                    let in_path = self.visible(table);
                    out.offer(&table.name.table, W_JOIN, table.uses, || {
                        let (label, insert) = self.table_label(table, in_path);
                        let quoted_alias = self.rules().quote_name(&alias);
                        Completion {
                            label: format!("{label} {alias} ON {}", condition.0).into(),
                            kind: CompletionKind::Join,
                            detail: Some("join on foreign key".into()),
                            insert: format!("{insert} {quoted_alias} ON {}", condition.1).into(),
                            table: None,
                        }
                    });
                }
            }
        }
    }

    /// In `ON`: the conditions that join the table just joined to the others.
    fn join_conditions(&self, out: &mut Builder, at: usize) {
        let Some(joined) = self
            .current
            .iter()
            .rev()
            .find(|r| r.via == Via::Join && r.tokens.start < at)
        else {
            return;
        };
        let Source::Table(table) = self.statement.resolve(joined, self.ctes) else {
            return;
        };
        let Some(handle) = joined.handle() else {
            return;
        };
        for (other, other_handle) in self.scope_tables() {
            if self.rules().same(other_handle, handle) {
                continue;
            }
            for (label, insert) in conditions(self.rules(), table, handle, other, other_handle) {
                out.offer(&label, W_JOIN, 0, || Completion {
                    label: label.as_str().into(),
                    kind: CompletionKind::Join,
                    detail: Some("foreign key".into()),
                    insert: insert.into(),
                    table: None,
                });
            }
        }
    }

    /// Columns, aliases, functions and keywords, for an expression.
    fn expression(&self, out: &mut Builder, phrases: &[&str]) {
        // Keyed so names the dialect treats as the same count together.
        let mut counts: HashMap<Cow<'_, str>, u32> = HashMap::new();
        let current: Vec<(&Ref<'a>, Vec<ColumnInfo<'a>>)> =
            self.current.iter().map(|r| (r, self.columns(r))).collect();
        for (_, columns) in &current {
            for c in columns {
                *counts.entry(self.rules().match_key(&c.name)).or_default() += 1;
            }
        }
        for (r, columns) in &current {
            for c in columns {
                let ambiguous = counts
                    .get(self.rules().match_key(&c.name).as_ref())
                    .is_some_and(|&n| n > 1);
                offer_column(out, r, c, ambiguous, W_COLUMN);
            }
            if let Some(handle) = r.handle() {
                out.offer(handle, W_ALIAS, 0, || Completion {
                    label: handle.into(),
                    kind: CompletionKind::Alias,
                    detail: r.table.as_deref().filter(|t| *t != handle).map(Into::into),
                    insert: self.rules().quote_name(handle).into(),
                    table: None,
                });
            }
        }
        for r in self.outer {
            for c in self.columns(r) {
                offer_column(out, r, &c, true, W_OUTER_COLUMN);
            }
        }
        for (name, signature) in self.rules().functions {
            out.offer(name, W_FUNCTION, 0, || Completion {
                label: (*name).into(),
                kind: CompletionKind::Function,
                detail: Some((*signature).into()),
                insert: if signature.contains("()") {
                    format!("{name}()").into()
                } else {
                    format!("{name}(").into()
                },
                table: None,
            });
        }
        out.keywords(phrases, W_KEYWORD);
    }

    fn columns(&self, r: &Ref<'a>) -> Vec<ColumnInfo<'a>> {
        match self.statement.resolve(r, self.ctes) {
            Source::Table(t) => t
                .columns
                .iter()
                .map(|c| ColumnInfo {
                    name: Cow::Borrowed(&c.name),
                    type_name: Some(&c.type_name),
                })
                .collect(),
            Source::Columns(names) => names
                .into_iter()
                .map(|name| ColumnInfo {
                    name,
                    type_name: None,
                })
                .collect(),
            Source::Unknown => Vec::new(),
        }
    }

    /// Columns of the INSERT or UPDATE target, unqualified; in an INSERT
    /// column list, without those already listed.
    fn target_columns(&self, out: &mut Builder, via: Via, at: usize) {
        let Some(target) = self.current.iter().find(|r| r.via == via) else {
            return;
        };
        let listed: Vec<&str> = if via == Via::Into {
            let open = target.tokens.end;
            (open..at)
                .filter_map(|i| self.statement.sig(i))
                .filter(|s| s.is_name())
                .map(|s| s.name.as_ref())
                .collect()
        } else {
            Vec::new()
        };
        for c in self.columns(target) {
            if listed.iter().any(|l| self.rules().same(l, &c.name)) {
                continue;
            }
            out.offer(&c.name, W_COLUMN, 0, || Completion {
                label: c.name.as_ref().into(),
                kind: CompletionKind::Column,
                detail: c.type_name.map(Into::into),
                insert: self.rules().quote_name(&c.name).into(),
                table: None,
            });
        }
        if via == Via::Update {
            out.keywords(&["where", "from", "returning"], W_KEYWORD);
        }
    }

    /// After `q.` or `s.t.`: the columns of `q`, or the tables of schema `q`.
    fn qualified(&self, out: &mut Builder, names: &[Cow<'a, str>], clause: Clause, at: usize) {
        match names {
            [q] => {
                let found = self
                    .current
                    .iter()
                    .chain(self.outer.iter().copied())
                    .filter(|r| !r.tokens.contains(&at))
                    .find(|r| r.handle().is_some_and(|h| self.rules().same(h, q)));
                let columns = found.map_or_default(|r| self.columns(r));
                if !columns.is_empty() {
                    for c in columns {
                        out.offer(&c.name, W_COLUMN, 0, || column(self.rules(), &c, None));
                    }
                    return;
                }
                let schema_tables: Vec<&Table> = self
                    .catalog()
                    .readable()
                    .filter(|t| self.rules().same(&t.name.schema, q))
                    .collect();
                if !schema_tables.is_empty() {
                    for t in schema_tables {
                        out.offer(&t.name.table, W_TABLE, t.uses, || Completion {
                            label: t.name.table.clone(),
                            kind: kind_of(t),
                            detail: t.comment.clone(),
                            insert: self.rules().quote_name(&t.name.table).into(),
                            // The choice outlives the catalog it came from.
                            table: Some(t.name.clone()),
                        });
                    }
                    return;
                }
                if !matches!(clause, Clause::FromTarget | Clause::JoinTarget)
                    && let Some(t) = self.statement.table(None, q)
                {
                    for c in &t.columns {
                        out.offer(&c.name, W_COLUMN, 0, || column_of(self.rules(), c));
                    }
                }
            }
            [schema, table] => {
                if let Some(t) = self.statement.table(Some(schema), table) {
                    for c in &t.columns {
                        out.offer(&c.name, W_COLUMN, 0, || column_of(self.rules(), c));
                    }
                }
            }
            _ => {}
        }
    }
}

#[derive(Debug)]
struct ColumnInfo<'a> {
    name: Cow<'a, str>,
    type_name: Option<&'a str>,
}

fn column(rules: &Rules, c: &ColumnInfo<'_>, qualifier: Option<&str>) -> Completion {
    let quote_name = |n| rules.quote_name(n);
    let insert = qualifier.map_or_else(
        || quote_name(&c.name).into_owned(),
        |q| format!("{}.{}", quote_name(q), quote_name(&c.name)),
    );
    let label = qualifier.map_or_else(|| c.name.to_string(), |q| format!("{q}.{}", c.name));
    Completion {
        label: label.into(),
        kind: CompletionKind::Column,
        detail: c.type_name.map(Into::into),
        insert: insert.into(),
        table: None,
    }
}

fn column_of(rules: &Rules, c: &sequelizer_context::Column) -> Completion {
    let quote_name = |n| rules.quote_name(n);
    Completion {
        label: c.name.clone(),
        kind: CompletionKind::Column,
        detail: Some(c.type_name.clone()),
        insert: quote_name(&c.name).into(),
        table: None,
    }
}

/// A column of `r`, qualified by its handle when another table in scope
/// has a column of the same name.
fn offer_column(out: &mut Builder, r: &Ref<'_>, c: &ColumnInfo<'_>, qualify: bool, weight: u32) {
    let handle = r.handle();
    out.offer(&c.name, weight, 0, || {
        let mut item = column(out.rules, c, handle.filter(|_| qualify));
        item.detail = Some(match (c.type_name, handle) {
            (Some(t), Some(h)) => format!("{t} · {h}").into(),
            (Some(t), None) => t.into(),
            (None, Some(h)) => h.into(),
            (None, None) => "column".into(),
        });
        item
    });
}

/// Join conditions between `table` (as `handle`) and `other` (as
/// `other_handle`), from foreign keys either way, `table`'s side first:
/// (label, insert).
fn conditions(
    rules: &Rules,
    table: &Table,
    handle: &str,
    other: &Table,
    other_handle: &str,
) -> Vec<(String, String)> {
    // Column pairs as (table's column, other's column).
    let outgoing = table
        .references
        .iter()
        .filter(|r| r.target == other.name)
        .map(|r| {
            r.columns
                .iter()
                .zip(r.target_columns.iter())
                .collect::<Vec<_>>()
        });
    let incoming = other
        .references
        .iter()
        .filter(|r| r.target == table.name && table.name != other.name)
        .map(|r| {
            r.target_columns
                .iter()
                .zip(r.columns.iter())
                .collect::<Vec<_>>()
        });
    outgoing
        .chain(incoming)
        .map(|pairs| {
            let label = pairs
                .iter()
                .map(|(mine, theirs)| format!("{handle}.{mine} = {other_handle}.{theirs}"))
                .collect::<Vec<_>>()
                .join(" AND ");
            let insert = pairs
                .iter()
                .map(|(mine, theirs)| {
                    format!(
                        "{}.{} = {}.{}",
                        rules.quote_name(handle),
                        rules.quote_name(mine),
                        rules.quote_name(other_handle),
                        rules.quote_name(theirs)
                    )
                })
                .collect::<Vec<_>>()
                .join(" AND ");
            (label, insert)
        })
        .collect()
}

/// Initials of the table's name parts (`order_items` → `oi`), made unique
/// and never a reserved word.
fn new_alias(rules: &Rules, table: &str, taken: &[String]) -> String {
    let initials: String = table
        .split('_')
        .filter_map(|p| p.chars().next())
        .flat_map(char::to_lowercase)
        .collect();
    let base = if initials.is_empty() {
        "t".to_owned()
    } else {
        initials
    };
    let free = |candidate: &str| {
        !taken.iter().any(|t| rules.same(t, candidate))
            && !rules
                .keyword(candidate)
                .is_some_and(|c| rules.quote_categories.contains(&c))
    };
    if free(&base) {
        return base;
    }
    (2_u32..1_000)
        .map(|n| format!("{base}{n}"))
        .find(|c| free(c))
        .unwrap_or(base)
}
