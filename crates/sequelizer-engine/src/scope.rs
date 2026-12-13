//! What the AI may read on a connection, within what its login can: every
//! table and view, or only some schemas and tables the person names. The
//! login stays the connection's own (one login per connection); the scope
//! is checked against what the server itself resolved for each statement.

use std::fmt;
use std::sync::Arc;

use crate::Protection;

/// Schemas whose relations are always readable: the catalog, which holds
/// names and definitions, never a table's rows.
const CATALOG: [&str; 2] = ["pg_catalog", "information_schema"];

/// One schema, or one table or view in it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ScopeEntry {
    pub schema: Box<str>,
    /// `None` for the whole schema.
    pub table: Option<Box<str>>,
}

impl ScopeEntry {
    fn covers(&self, schema: &str, table: &str) -> bool {
        *self.schema == *schema && self.table.as_deref().is_none_or(|t| t == table)
    }
}

impl fmt::Display for ScopeEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", Shown(&self.schema))?;
        match &self.table {
            Some(table) => write!(f, ".{}", Shown(table)),
            None => Ok(()),
        }
    }
}

/// A name as it is typed back: bare when PostgreSQL would read it so.
struct Shown<'a>(&'a str);

impl fmt::Display for Shown<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let bare = self
            .0
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
            && self
                .0
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '$');
        if bare {
            f.write_str(self.0)
        } else {
            write!(f, "\"{}\"", self.0.replace('"', "\"\""))
        }
    }
}

/// What the AI may read. Empty is everything the login can read.
/// Cloning is a pointer copy: a scope travels with each read.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct AiScope(Arc<[ScopeEntry]>);

/// Why typed scope text couldn't be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeError(pub Box<str>);

impl fmt::Display for ScopeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AiScope {
    /// Everything the login can read.
    #[must_use]
    pub fn everything() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn entries(&self) -> &[ScopeEntry] {
        &self.0
    }

    /// Whether nothing is left out.
    #[must_use]
    pub fn is_everything(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether the AI may read `schema.table`. The catalog always may be.
    #[must_use]
    pub fn allows(&self, schema: &str, table: &str) -> bool {
        self.is_everything()
            || CATALOG.contains(&schema)
            || self.0.iter().any(|entry| entry.covers(schema, table))
    }

    /// Whether moving to `self` from `now` lets the AI read something it
    /// couldn't.
    #[must_use]
    pub fn widens(&self, now: &Self) -> bool {
        if now.is_everything() {
            return false;
        }
        self.is_everything()
            || self.0.iter().any(|entry| match &entry.table {
                Some(table) => !now.allows(&entry.schema, table),
                None => !now
                    .0
                    .iter()
                    .any(|had| had.schema == entry.schema && had.table.is_none()),
            })
    }

    /// Whether moving to `self` from `now` must be confirmed by typing the
    /// database's name: reading more of production than before.
    #[must_use]
    pub fn needs_typed_confirmation(&self, now: &Self, protection: Protection) -> bool {
        protection == Protection::Protected && self.widens(now)
    }

    /// Reads what the person typed: schemas and `schema.table`s, separated
    /// by commas or lines. Names are read as PostgreSQL reads them: folded
    /// to lower case unless quoted. Nothing typed is everything.
    pub fn parse(text: &str) -> Result<Self, ScopeError> {
        let mut entries: Vec<ScopeEntry> = Vec::new();
        let mut rest = text.trim_start_matches(is_separator);
        while !rest.is_empty() {
            let (schema, after) = name(rest)?;
            let (table, after) = match after.strip_prefix('.') {
                Some(after) => {
                    let (table, after) = name(after)?;
                    (Some(table), after)
                }
                None => (None, after),
            };
            let after = after.trim_start_matches([' ', '\t']);
            if !after.is_empty() && !after.starts_with(is_separator) {
                return Err(ScopeError(
                    format!("“{}” isn't a schema or schema.table", line_of(rest)).into(),
                ));
            }
            let entry = ScopeEntry { schema, table };
            if !entries.contains(&entry) {
                entries.push(entry);
            }
            rest = after.trim_start_matches(is_separator);
        }
        Ok(Self(entries.into()))
    }

    /// The scope as it is typed: what [`Self::parse`] reads back.
    #[must_use]
    pub fn text(&self) -> String {
        self.0
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The same scope with `schema` in it, or out of it if it was.
    #[must_use]
    pub fn toggled(&self, schema: &str) -> Self {
        let whole = |entry: &ScopeEntry| *entry.schema == *schema && entry.table.is_none();
        if self.0.iter().any(whole) {
            Self(self.0.iter().filter(|e| !whole(e)).cloned().collect())
        } else {
            Self(
                self.0
                    .iter()
                    .filter(|e| *e.schema != *schema)
                    .cloned()
                    .chain([ScopeEntry {
                        schema: schema.into(),
                        table: None,
                    }])
                    .collect(),
            )
        }
    }

    /// Whether all of `schema` is in the scope (and the scope isn't
    /// everything).
    #[must_use]
    pub fn has_schema(&self, schema: &str) -> bool {
        self.0
            .iter()
            .any(|entry| *entry.schema == *schema && entry.table.is_none())
    }

    /// In a few words, for the screens and the audit log.
    #[must_use]
    pub fn words(&self) -> String {
        if self.is_everything() {
            "everything its login can read".to_owned()
        } else {
            format!("only {}", self.text())
        }
    }
}

fn is_separator(c: char) -> bool {
    matches!(c, ',' | '\n' | '\r' | ' ' | '\t' | ';')
}

/// The typed entry starting `text`, for a message.
fn line_of(text: &str) -> &str {
    text.split([',', '\n', ';']).next().unwrap_or(text).trim()
}

/// One name at the start of `text`, and what follows it.
fn name(text: &str) -> Result<(Box<str>, &str), ScopeError> {
    if let Some(quoted) = text.strip_prefix('"') {
        let mut read = String::new();
        let mut chars = quoted.char_indices();
        while let Some((at, c)) = chars.next() {
            if c != '"' {
                read.push(c);
                continue;
            }
            let after = quoted.get(at + 1..).unwrap_or("");
            if after.starts_with('"') {
                read.push('"');
                chars.next();
                continue;
            }
            if read.is_empty() {
                return Err(ScopeError("an empty name in quotes".into()));
            }
            return Ok((read.into(), after));
        }
        return Err(ScopeError(
            format!("a quote isn't closed in “{}”", line_of(text)).into(),
        ));
    }
    let end = text
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
        .unwrap_or(text.len());
    let (word, after) = text.split_at(end);
    if word.is_empty() {
        return Err(ScopeError(
            format!("“{}” isn't a schema or schema.table", line_of(text)).into(),
        ));
    }
    Ok((word.to_lowercase().into(), after))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(text: &str) -> AiScope {
        AiScope::parse(text).unwrap()
    }

    #[test]
    fn nothing_typed_is_everything() {
        assert!(scope("").is_everything());
        assert!(scope(" , \n").is_everything());
        assert!(scope("").allows("billing", "invoices"));
    }

    #[test]
    fn schemas_and_tables_are_read_as_postgresql_reads_them() {
        let typed = scope("Billing, public.orders\n\"Sales Team\".\"Q1\"");
        assert_eq!(typed.entries().len(), 3);
        assert!(typed.allows("billing", "invoices"));
        assert!(!typed.allows("Billing", "invoices"));
        assert!(typed.allows("public", "orders"));
        assert!(!typed.allows("public", "customers"));
        assert!(typed.allows("Sales Team", "Q1"));
        assert_eq!(
            typed.text(),
            "billing, public.orders, \"Sales Team\".\"Q1\""
        );
        assert_eq!(AiScope::parse(&typed.text()).unwrap(), typed);
    }

    #[test]
    fn the_catalog_is_always_readable() {
        let typed = scope("billing");
        assert!(typed.allows("pg_catalog", "pg_class"));
        assert!(typed.allows("information_schema", "columns"));
    }

    #[test]
    fn what_isnt_a_name_is_refused() {
        assert!(AiScope::parse("public.orders x").is_err());
        assert!(AiScope::parse("\"open").is_err());
        assert!(AiScope::parse("public.").is_err());
        assert!(AiScope::parse("\"\"").is_err());
    }

    #[test]
    fn reading_more_of_production_needs_the_name() {
        let billing = scope("billing");
        let one = scope("billing.invoices");
        let both = scope("billing, public");
        let all = AiScope::everything();
        assert!(both.widens(&billing));
        assert!(all.widens(&billing));
        assert!(billing.widens(&one));
        assert!(!one.widens(&billing));
        assert!(!billing.widens(&both));
        assert!(!billing.widens(&all));
        assert!(both.needs_typed_confirmation(&billing, Protection::Protected));
        assert!(!both.needs_typed_confirmation(&billing, Protection::Shared));
    }

    #[test]
    fn a_schema_is_toggled_whole() {
        let typed = scope("public.orders").toggled("public");
        assert_eq!(typed.text(), "public");
        assert!(typed.toggled("public").is_everything());
        assert!(scope("billing").toggled("public").has_schema("public"));
    }
}
