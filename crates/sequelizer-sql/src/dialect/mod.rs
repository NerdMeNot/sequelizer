//! What differs between SQL dialects, as data. One lexer, splitter and
//! completer read a dialect's [`Rules`]; nothing else branches on the
//! dialect.

mod duckdb;
mod mysql;
mod postgres;
mod sqlite;

use std::borrow::Cow;

use sequelizer_engine::question::Step;

use crate::Dialect;
use crate::keywords::{self, Category};
use crate::lex::StringKind;

/// The rules of `dialect`.
pub(crate) const fn rules(dialect: Dialect) -> &'static Rules {
    match dialect {
        Dialect::Postgres => &postgres::RULES,
        Dialect::Sqlite => &sqlite::RULES,
        Dialect::DuckDb => &duckdb::RULES,
        Dialect::MySql | Dialect::MariaDb => &mysql::RULES,
    }
}

/// Everything the lexer, splitter and completer need to know about a dialect.
#[derive(Debug)]
pub(crate) struct Rules {
    /// The ways to quote a name.
    pub quotes: &'static [Quote],
    pub comments: Comments,
    pub strings: Strings,
    pub params: Params,
    pub operators: Operators,
    /// `::` is a cast.
    pub cast: bool,
    /// Single-character punctuation.
    pub punctuation: &'static [u8],
    pub numbers: Numbers,
    /// How unquoted names are folded.
    pub fold: Fold,
    pub words: Words,
    /// Common functions: name and signature.
    pub functions: &'static [(&'static str, &'static str)],
    /// Keyword categories that must be quoted to be used as a name.
    pub quote_categories: &'static [Category],
    pub body: Body,
    pub phrases: Phrases,
    pub writes: Writes,
}

/// How SQL the app writes itself says what dialects say differently.
#[derive(Debug)]
pub(crate) struct Writes {
    /// It groups by several things at once (`GROUPING SETS`).
    pub sets: bool,
    /// It takes `NULLS LAST`, which its descending order needs.
    pub nulls_last: bool,
    /// Its home schema may stand before a table's name. Not in MySQL, where
    /// that is another database's name on another server.
    pub home: bool,
    /// A value as text.
    pub as_text: fn(&str) -> String,
    /// A column that isn't this value, an empty one counted as not it.
    pub differs: fn(&str, &str) -> String,
    /// A text as a literal, whatever is in it.
    pub text: fn(&str) -> String,
    /// A day, from its quoted literal: `DATE '2026-10-05'`.
    pub day: fn(&str) -> String,
    /// The start of the hour, day, week… a time is in.
    pub start_of: fn(Step, &str) -> String,
    /// Other ways people and models write that, the time where `{}` is.
    /// Each gives the stretch's first day, as `start_of` does.
    pub also_starts: &'static [(Step, &'static str)],
    /// The moment that long ago: `3 days`.
    pub ago: fn(&str) -> String,
    /// Whether a column's text holds a quoted literal, ignoring case.
    pub contains: fn(&str, &str) -> String,
    /// The first so many characters of a column, as the grid shows it.
    pub first: fn(&str, usize) -> String,
}

/// Comment forms.
#[derive(Debug)]
pub(crate) struct Comments {
    /// What starts a comment to the end of the line.
    pub line: &'static str,
    /// Whether that is one only with a space after it.
    pub spaced: bool,
    /// Whether `#` starts one too.
    pub hash: bool,
    /// Whether `/* /* */ */` nests.
    pub nested: bool,
}

/// String forms beyond `'…'` with `''` escaping.
#[derive(Debug)]
pub(crate) struct Strings {
    /// Letters (lowercase) that may prefix a `'…'` string, and how the
    /// string treats backslashes.
    pub prefixes: &'static [(u8, StringKind)],
    /// How a plain `'…'` treats backslashes.
    pub plain: StringKind,
    /// `"…"` is a string too, and no name.
    pub double: bool,
    /// `U&'…'` strings and `U&"…"` names.
    pub unicode: bool,
    /// `$$…$$` and `$tag$…$tag$` strings.
    pub dollar_quotes: bool,
}

/// A way to quote a name.
#[derive(Debug)]
pub(crate) struct Quote {
    pub open: u8,
    pub close: u8,
    /// Whether a doubled closer stands for one inside the name.
    pub doubled: bool,
}

/// Parameter forms.
#[derive(Debug)]
pub(crate) struct Params {
    /// `$1`.
    pub dollar_numbers: bool,
    /// `?` and `?NNN`.
    pub question: bool,
    /// Prefixes of named parameters (`:name`, `@name`, `$name`). Where `::`
    /// isn't a cast they may hold `::` parts and end in a `(…)` suffix.
    pub named: &'static [u8],
}

/// How operators are formed.
#[derive(Debug)]
pub(crate) enum Operators {
    /// Any run of `chars`; a multi-character one ends in `+` or `-` only if
    /// it holds one of `special` (PostgreSQL's rule).
    Composed {
        chars: &'static [u8],
        special: &'static [u8],
    },
    /// A fixed set, matched longest first.
    Fixed(&'static [&'static str]),
}

/// Number forms beyond decimals and exponents.
#[derive(Debug)]
pub(crate) struct Numbers {
    /// Letters after a leading `0` that start another base: `x`, `o`, `b`.
    pub radixes: &'static [u8],
    /// `1_000`.
    pub separators: bool,
}

/// How unquoted names are folded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fold {
    /// To lowercase; quoted names match exactly (PostgreSQL).
    Lower,
    /// To uppercase; quoted names match exactly.
    #[expect(
        dead_code,
        reason = "for dialects that fold up, such as Snowflake; none yet"
    )]
    Upper,
    /// Kept as written; every name matches ignoring ASCII case (SQLite).
    AsWritten,
}

/// Sorted, lowercase word lists.
#[derive(Debug)]
pub(crate) struct Words {
    pub keywords: &'static [(&'static str, Category)],
    /// Type names, coloured as types.
    pub types: &'static [&'static str],
    /// Types that are also everyday names: coloured as types only after `::`.
    pub ambiguous_types: &'static [&'static str],
    /// Unreserved keywords that are usually names in real schemas.
    pub common_names: &'static [&'static str],
    /// Keywords written like function calls: `coalesce(`.
    pub function_keywords: &'static [&'static str],
}

/// A statement body whose semicolons do not end the statement, such as
/// PostgreSQL's `BEGIN ATOMIC … END`, SQLite's trigger `BEGIN … END`, or
/// that of anything `MySQL` stores.
#[derive(Debug)]
pub(crate) struct Body {
    /// The keywords that open it, in order.
    pub open: &'static [&'static str],
    /// The keywords one of which must come earlier in the statement; none
    /// where nothing must.
    pub after: &'static [&'static str],
    /// What `END` also closes inside it, by name (`END IF`), and which
    /// opened nothing here. Where there are any, bodies nest.
    pub blocks: &'static [&'static str],
}

/// Keyword phrases offered at each point of a statement.
#[derive(Debug)]
pub(crate) struct Phrases {
    pub start: &'static [&'static str],
    pub after_from: &'static [&'static str],
    /// Words before a table in FROM (`lateral`).
    pub table_modifiers: &'static [&'static str],
    pub after_into: &'static [&'static str],
    pub select: &'static [&'static str],
    pub expression: &'static [&'static str],
    pub group: &'static [&'static str],
    pub order: &'static [&'static str],
    pub limit: &'static [&'static str],
}

impl Rules {
    pub fn keyword(&self, word: &str) -> Option<Category> {
        keywords::lookup(self.words.keywords, word)
    }

    pub fn is_type(&self, word: &str) -> bool {
        keywords::contains(self.words.types, word)
    }

    pub fn is_ambiguous_type(&self, word: &str) -> bool {
        keywords::contains(self.words.ambiguous_types, word)
    }

    pub fn is_common_name(&self, word: &str) -> bool {
        keywords::contains(self.words.common_names, word)
    }

    pub fn is_function_keyword(&self, word: &str) -> bool {
        keywords::contains(self.words.function_keywords, word)
    }

    /// The quote `open` starts, if any.
    pub fn opening(&self, open: u8) -> Option<&Quote> {
        self.quotes.iter().find(|q| q.open == open)
    }

    /// The quote `close` ends, if any.
    pub fn closing(&self, close: u8) -> Option<&Quote> {
        self.quotes.iter().find(|q| q.close == close)
    }

    /// The prefix letter's string kind, for a one-letter word before `'`.
    pub fn string_prefix(&self, word: &str) -> Option<StringKind> {
        match word.as_bytes() {
            [letter] => self
                .strings
                .prefixes
                .iter()
                .find(|(l, _)| *l == letter.to_ascii_lowercase())
                .map(|&(_, kind)| kind),
            _ => None,
        }
    }

    pub fn operator_start(&self, b: u8) -> bool {
        match self.operators {
            Operators::Composed { chars, .. } => chars.contains(&b),
            Operators::Fixed(ops) => ops.iter().any(|op| op.as_bytes().first() == Some(&b)),
        }
    }

    /// An unquoted name as the database sees it.
    pub fn fold<'a>(&self, word: &'a str) -> Cow<'a, str> {
        let change = |wrong: fn(&u8) -> bool| word.as_bytes().iter().any(wrong);
        match self.fold {
            Fold::Lower if change(u8::is_ascii_uppercase) => Cow::Owned(word.to_ascii_lowercase()),
            Fold::Upper if change(u8::is_ascii_lowercase) => Cow::Owned(word.to_ascii_uppercase()),
            _ => Cow::Borrowed(word),
        }
    }

    /// Whether two folded names name the same thing.
    pub fn same(&self, a: &str, b: &str) -> bool {
        match self.fold {
            Fold::AsWritten => a.eq_ignore_ascii_case(b),
            Fold::Lower | Fold::Upper => a == b,
        }
    }

    /// A key that is equal for names that are the same.
    pub fn match_key<'a>(&self, name: &'a str) -> Cow<'a, str> {
        match self.fold {
            Fold::AsWritten if name.bytes().any(|b| b.is_ascii_uppercase()) => {
                Cow::Owned(name.to_ascii_lowercase())
            }
            _ => Cow::Borrowed(name),
        }
    }

    /// A name as it must be written: quoted when folding would change it,
    /// when it holds other characters, or when it is a keyword that cannot
    /// be a name.
    pub fn quote_name<'a>(&self, name: &'a str) -> Cow<'a, str> {
        let letter_ok = |b: u8| match self.fold {
            Fold::Lower => b.is_ascii_lowercase(),
            Fold::Upper => b.is_ascii_uppercase(),
            Fold::AsWritten => b.is_ascii_alphabetic(),
        };
        let plain = name.bytes().enumerate().all(|(i, b)| {
            letter_ok(b) || b == b'_' || b >= 0x80 || (i > 0 && (b.is_ascii_digit() || b == b'$'))
        });
        let reserved = self
            .keyword(name)
            .is_some_and(|c| self.quote_categories.contains(&c));
        let quote = self.quotes.first();
        match quote {
            Some(q) if !plain || name.is_empty() || reserved => {
                let (open, close) = (char::from(q.open), char::from(q.close));
                let body = if q.doubled {
                    name.replace(close, &format!("{close}{close}"))
                } else {
                    name.to_owned()
                };
                Cow::Owned(format!("{open}{body}{close}"))
            }
            _ => Cow::Borrowed(name),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted(list: &[&str]) -> bool {
        list.windows(2).all(|w| matches!(w, [a, b] if a < b))
    }

    #[test]
    fn lists_are_sorted_so_binary_search_works() {
        for dialect in Dialect::ALL {
            let words = &rules(dialect).words;
            assert!(
                words
                    .keywords
                    .windows(2)
                    .all(|w| matches!(w, [a, b] if a.0 < b.0)),
                "{dialect:?}"
            );
            for list in [
                words.types,
                words.ambiguous_types,
                words.common_names,
                words.function_keywords,
            ] {
                assert!(sorted(list), "{dialect:?}: {list:?}");
                assert!(
                    list.iter()
                        .all(|w| w.bytes().all(|b| !b.is_ascii_uppercase()))
                );
            }
        }
    }

    #[test]
    fn sqlite_has_its_147_keywords() {
        assert_eq!(rules(Dialect::Sqlite).words.keywords.len(), 147);
    }

    #[test]
    fn fixed_operators_are_listed_longest_first() {
        for dialect in Dialect::ALL {
            if let Operators::Fixed(ops) = rules(dialect).operators {
                assert!(
                    ops.windows(2)
                        .all(|w| matches!(w, [a, b] if a.len() >= b.len()))
                );
            }
        }
    }

    #[test]
    fn names_are_quoted_by_each_dialects_rules() {
        let pg = rules(Dialect::Postgres);
        let lite = rules(Dialect::Sqlite);
        assert_eq!(pg.quote_name("Event"), "\"Event\"");
        assert_eq!(lite.quote_name("Event"), "Event");
        assert_eq!(lite.quote_name("order"), "\"order\"");
        assert_eq!(lite.quote_name("key"), "key");
        assert_eq!(pg.quote_name("a\"b"), "\"a\"\"b\"");
        assert!(lite.same("Orders", "orders"));
        assert!(!pg.same("Orders", "orders"));
    }
}
