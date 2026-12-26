//! What a table's rows are narrowed to: a few tests on columns, all of
//! which a row must pass. Engine-neutral: each driver writes them in its
//! own SQL; the grid's chips describe them in words.

use std::fmt::Write as _;

/// One test on one column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filter {
    pub column: Box<str>,
    /// The column's type as the engine writes it (`bigint`,
    /// `timestamp with time zone`): values are read as this type.
    pub type_name: Box<str>,
    pub test: Test,
}

/// What a column's value is tested for. Values are text, as typed or as
/// the engine wrote them; the engine reads them as the column's type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Test {
    Equals(Box<str>),
    NotEquals(Box<str>),
    /// Any of these; none matches nothing.
    OneOf(Box<[Box<str>]>),
    /// The value, as text, holds this (ignoring case).
    Contains(Box<str>),
    Above(Box<str>),
    Below(Box<str>),
    /// This or above; a time from this on.
    AtLeast(Box<str>),
    /// This or below.
    AtMost(Box<str>),
    IsNull,
    IsNotNull,
    /// A time within the last `amount` units, up to now.
    InLast {
        amount: u32,
        unit: Unit,
    },
    /// In a JSON document, the value at `path` (keys, and elements'
    /// places as numbers), as text, is `value`.
    PathEquals {
        path: Box<[Box<str>]>,
        value: Box<str>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Minute,
    Hour,
    Day,
    Week,
}

impl Unit {
    pub const ALL: [Self; 4] = [Self::Minute, Self::Hour, Self::Day, Self::Week];

    /// The unit's word, for `amount` of it: `1 hour`, `3 days`.
    #[must_use]
    pub const fn word(self, amount: u32) -> &'static str {
        match (self, amount) {
            (Self::Minute, 1) => "minute",
            (Self::Minute, _) => "minutes",
            (Self::Hour, 1) => "hour",
            (Self::Hour, _) => "hours",
            (Self::Day, 1) => "day",
            (Self::Day, _) => "days",
            (Self::Week, 1) => "week",
            (Self::Week, _) => "weeks",
        }
    }
}

/// Which tests suit a column, from its type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Number,
    /// A point in time or a date: ordered, and "in the last".
    Time,
    Text,
    Boolean,
    /// JSON documents: matched as text.
    Json,
    /// Anything else (arrays, ranges, geometry, user types): equality,
    /// text search and null only.
    Other,
}

impl Family {
    /// The family of a type as the engine writes it. Words common to SQL
    /// engines; an engine whose names differ maps them before asking.
    #[must_use]
    pub fn of(type_name: &str) -> Self {
        let base = type_name
            .split('(')
            .next()
            .unwrap_or(type_name)
            .trim()
            .to_ascii_lowercase();
        // MySQL's: `int unsigned zerofill`.
        let base = base.split_once(" unsigned").map_or(&*base, |(of, _)| of);
        if base.ends_with("[]") {
            return Self::Other;
        }
        match base {
            "smallint" | "integer" | "bigint" | "int" | "int2" | "int4" | "int8" | "numeric"
            | "decimal" | "real" | "double precision" | "float4" | "float8" | "money" | "oid"
            | "double" | "float" | "tinyint" | "hugeint" | "utinyint" | "usmallint"
            | "uinteger" | "ubigint" | "uhugeint" | "bignum" | "number" | "mediumint"
            | "unsigned big int" | "year" => Self::Number,
            "timestamp with time zone"
            | "timestamp without time zone"
            | "timestamp"
            | "timestamptz"
            | "timestamp_s"
            | "timestamp_ms"
            | "timestamp_ns"
            | "datetime"
            | "date" => Self::Time,
            "text" | "character varying" | "varchar" | "character" | "char" | "bpchar"
            | "nchar" | "nvarchar" | "varying character" | "native character" | "clob"
            | "string" | "citext" | "name" | "uuid" | "inet" | "cidr" | "tinytext"
            | "mediumtext" | "longtext" | "inet4" | "inet6" => Self::Text,
            // As MySQL writes one, its values with it; other engines' are
            // types of their own.
            "enum" | "set" if type_name.starts_with(['e', 's']) => Self::Text,
            "boolean" | "bool" => Self::Boolean,
            "json" | "jsonb" => Self::Json,
            _ => Self::Other,
        }
    }

    /// The kinds of test offered for this family, the likeliest first.
    #[must_use]
    pub const fn tests(self) -> &'static [TestKind] {
        use TestKind::{
            Above, AtLeast, AtMost, Below, Contains, Equals, InLast, IsNotNull, IsNull, NotEquals,
            OneOf,
        };
        match self {
            Self::Number => &[
                Equals, NotEquals, Above, AtLeast, Below, AtMost, OneOf, IsNull, IsNotNull,
            ],
            Self::Time => &[InLast, AtLeast, Above, Below, Equals, IsNull, IsNotNull],
            Self::Text => &[
                Equals, OneOf, Contains, NotEquals, Above, Below, IsNull, IsNotNull,
            ],
            Self::Boolean => &[Equals, IsNull, IsNotNull],
            Self::Json => &[Contains, IsNull, IsNotNull],
            Self::Other => &[Equals, OneOf, NotEquals, Contains, IsNull, IsNotNull],
        }
    }
}

/// A test without its values, for choosing one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestKind {
    Equals,
    NotEquals,
    OneOf,
    Contains,
    Above,
    Below,
    AtLeast,
    AtMost,
    IsNull,
    IsNotNull,
    InLast,
    /// Made from the JSON viewer; never offered in the filter editor.
    PathEquals,
}

impl TestKind {
    /// Its words between the column and the value, as the filter's
    /// editor shows them.
    #[must_use]
    pub const fn words(self, family: Family) -> &'static str {
        match (self, family) {
            (Self::Equals, _) => "is",
            (Self::NotEquals, _) => "is not",
            (Self::OneOf, _) => "is one of",
            (Self::Contains, _) => "contains",
            (Self::Above, Family::Time) => "is after",
            (Self::Below, Family::Time) => "is before",
            (Self::AtLeast, Family::Time) => "is from",
            (Self::AtMost, Family::Time) => "is up to",
            (Self::Above, _) => "is more than",
            (Self::Below, _) => "is less than",
            (Self::AtLeast, _) => "is at least",
            (Self::AtMost, _) => "is at most",
            (Self::IsNull, _) => "is empty (NULL)",
            (Self::IsNotNull, _) => "is not empty",
            (Self::InLast, _) => "in the last",
            (Self::PathEquals, _) => "at its path is",
        }
    }

    /// Whether it needs a value typed.
    #[must_use]
    pub const fn takes_value(self) -> bool {
        !matches!(self, Self::IsNull | Self::IsNotNull)
    }
}

impl Test {
    #[must_use]
    pub const fn kind(&self) -> TestKind {
        match self {
            Self::Equals(_) => TestKind::Equals,
            Self::NotEquals(_) => TestKind::NotEquals,
            Self::OneOf(_) => TestKind::OneOf,
            Self::Contains(_) => TestKind::Contains,
            Self::Above(_) => TestKind::Above,
            Self::Below(_) => TestKind::Below,
            Self::AtLeast(_) => TestKind::AtLeast,
            Self::AtMost(_) => TestKind::AtMost,
            Self::IsNull => TestKind::IsNull,
            Self::IsNotNull => TestKind::IsNotNull,
            Self::InLast { .. } => TestKind::InLast,
            Self::PathEquals { .. } => TestKind::PathEquals,
        }
    }
}

impl Filter {
    /// The filter in words, for its chip: `placed_at in last 1 hour`,
    /// `status in (pending, cancelled)`.
    #[must_use]
    pub fn describe(&self) -> String {
        let column = &self.column;
        match &self.test {
            Test::Equals(v) => format!("{column} = {v}"),
            Test::NotEquals(v) => format!("{column} ≠ {v}"),
            Test::OneOf(values) => {
                let mut text = format!("{column} in (");
                for (i, v) in values.iter().enumerate() {
                    if i > 0 {
                        text.push_str(", ");
                    }
                    text.push_str(v);
                }
                text.push(')');
                text
            }
            Test::Contains(v) => format!("{column} contains {v}"),
            Test::Above(v) => match Family::of(&self.type_name) {
                Family::Time => format!("{column} after {v}"),
                _ => format!("{column} > {v}"),
            },
            Test::Below(v) => match Family::of(&self.type_name) {
                Family::Time => format!("{column} before {v}"),
                _ => format!("{column} < {v}"),
            },
            Test::AtLeast(v) => match Family::of(&self.type_name) {
                Family::Time => format!("{column} from {v}"),
                _ => format!("{column} ≥ {v}"),
            },
            Test::AtMost(v) => match Family::of(&self.type_name) {
                Family::Time => format!("{column} up to {v}"),
                _ => format!("{column} ≤ {v}"),
            },
            Test::IsNull => format!("{column} is NULL"),
            Test::IsNotNull => format!("{column} is not NULL"),
            Test::PathEquals { path, value } => {
                let mut text = column.to_string();
                for step in path {
                    text.push('→');
                    text.push_str(step);
                }
                // Writing to a String cannot fail.
                write!(text, " = {value}").ok();
                text
            }
            Test::InLast { amount, unit } => {
                let mut text = format!("{column} in last ");
                // Writing to a String cannot fail.
                write!(text, "{amount} {}", unit.word(*amount)).ok();
                text
            }
        }
    }
}

/// Of `candidates`, the one closest to `value` by edit distance (letters
/// added, removed or changed, case ignored), when close enough to be a
/// likely slip: at most half of the longer word's letters differ.
#[must_use]
pub fn closest<'a>(value: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    candidates
        .into_iter()
        .filter_map(|candidate| {
            let distance = crate::objects::distance(value, candidate);
            let allowed = value.len().max(candidate.len()) / 2;
            (distance > 0 && distance <= allowed).then_some((distance, candidate))
        })
        .min_by_key(|&(distance, _)| distance)
        .map(|(_, candidate)| candidate)
}

#[cfg(test)]
mod tests {
    use super::{Family, Filter, Test, TestKind, Unit};

    fn filter(column: &str, type_name: &str, test: Test) -> Filter {
        Filter {
            column: column.into(),
            type_name: type_name.into(),
            test,
        }
    }

    #[test]
    fn a_chip_reads_as_the_board_writes_it() {
        assert_eq!(
            filter(
                "placed_at",
                "timestamp with time zone",
                Test::InLast {
                    amount: 1,
                    unit: Unit::Hour
                }
            )
            .describe(),
            "placed_at in last 1 hour"
        );
        assert_eq!(
            filter(
                "status",
                "text",
                Test::OneOf(["pending".into(), "cancelled".into()].into())
            )
            .describe(),
            "status in (pending, cancelled)"
        );
        assert_eq!(
            filter("placed_at", "date", Test::Above("2026-12-01".into())).describe(),
            "placed_at after 2026-12-01"
        );
        assert_eq!(
            filter("placed_at", "date", Test::AtLeast("2026-12-01".into())).describe(),
            "placed_at from 2026-12-01"
        );
        assert_eq!(
            filter("total", "bigint", Test::AtMost("5".into())).describe(),
            "total ≤ 5"
        );
        assert_eq!(
            filter("total", "numeric(10,2)", Test::Below("5".into())).describe(),
            "total < 5"
        );
        assert_eq!(
            filter("coupon", "text", Test::IsNull).describe(),
            "coupon is NULL"
        );
        assert_eq!(
            filter(
                "meta",
                "jsonb",
                Test::PathEquals {
                    path: ["device".into(), "os".into()].into(),
                    value: "iOS".into()
                }
            )
            .describe(),
            "meta→device→os = iOS"
        );
    }

    #[test]
    fn each_type_offers_the_tests_that_suit_it() {
        assert_eq!(Family::of("timestamp with time zone"), Family::Time);
        assert_eq!(Family::of("character varying(20)"), Family::Text);
        assert_eq!(Family::of("numeric(10,2)"), Family::Number);
        assert_eq!(Family::of("jsonb"), Family::Json);
        assert_eq!(Family::of("integer[]"), Family::Other);
        assert_eq!(Family::of("shop.order_status"), Family::Other);
        assert_eq!(Family::Time.tests()[0], TestKind::InLast);
        assert!(!Family::Json.tests().contains(&TestKind::Above));
        assert!(!TestKind::IsNull.takes_value());
        assert_eq!(TestKind::Above.words(Family::Time), "is after");
        assert_eq!(TestKind::Above.words(Family::Number), "is more than");
        assert_eq!(Unit::Day.word(3), "days");
    }

    #[test]
    fn the_closest_value_is_offered_only_when_it_is_a_likely_slip() {
        use super::closest;

        let values = ["pending", "paid", "cancelled", "held", "shipped"];
        assert_eq!(closest("canceled", values), Some("cancelled"));
        assert_eq!(closest("Shiped", values), Some("shipped"));
        assert_eq!(closest("on_hold", values), None);
        // An exact match isn't a suggestion.
        assert_eq!(closest("paid", values), None);
        assert_eq!(closest("", values), None);
        assert_eq!(closest("x", []), None);
        assert_eq!(closest("hel", ["held", "help"]), Some("held"));
    }
}
