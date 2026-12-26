//! Structure, the tab a table opens on: a line for each column (what it is,
//! whether it may be empty, the key it is part of, what it starts at, and what
//! it means), then the rules every row keeps. All of it was read with the
//! table: nothing here asks the server.

use std::borrow::Cow;

use gpui::{AnyElement, IntoElement, ParentElement, Styled, div, px, rgb};
use sequelizer_context::facts::Facts;
use sequelizer_engine::{
    ColumnDefault, ColumnDetail, ConstraintKind, Distinct, Index, IndexKind, Shape, TableDetails,
};

use crate::assets::Icon;
use crate::shell::flat::{code, figure, fixed, flat_table, flat_table_lit, grow, right, words};
use crate::shell::profile::whole;
use crate::theme::Palette;
use crate::theme::size::{ICON_SMALL, S1};
use crate::theme::ty::Type as _;
use crate::ui::icon;
use crate::units;

/// What the server numbers by itself, said the way most people look for it.
const COUNTS_UP: &str = "auto increment";

/// A type by the shorter of its two names, where the server writes the long
/// one: `timestamptz`, `varchar(20)`. The DDL tab keeps the server's own.
fn short_type(name: &str) -> Cow<'_, str> {
    let zoned = |long: &str, short: &str, zone: &str| {
        let rest = name.strip_prefix(long)?.strip_suffix(zone)?;
        // Nothing else may stand between: `(3)`, or nothing at all.
        (rest.is_empty() || (rest.starts_with('(') && rest.ends_with(')')))
            .then(|| Cow::Owned(format!("{short}{rest}")))
    };
    zoned("timestamp", "timestamptz", " with time zone")
        .or_else(|| zoned("timestamp", "timestamp", " without time zone"))
        .or_else(|| zoned("time", "timetz", " with time zone"))
        .or_else(|| zoned("time", "time", " without time zone"))
        .or_else(|| {
            let rest = name.strip_prefix("character varying")?;
            Some(Cow::Owned(format!("varchar{rest}")))
        })
        .unwrap_or(Cow::Borrowed(name))
}

/// What a column starts at, in the few words a list has room for.
fn starts_at(default: &ColumnDefault) -> Cow<'_, str> {
    match default {
        ColumnDefault::Expression(expression) if is_next_of_a_sequence(expression) => {
            COUNTS_UP.into()
        }
        ColumnDefault::Expression(expression) => {
            // `'other'::text` starts at 'other': its type is beside it.
            match expression.rsplit_once("::") {
                Some((value, type_name)) if plain_cast(value, type_name) => value.into(),
                _ => Cow::Borrowed(&**expression),
            }
        }
        ColumnDefault::Identity { .. } => COUNTS_UP.into(),
        ColumnDefault::Generated { expression, .. } => format!("= {expression}").into(),
    }
}

/// Whether it is a `serial` column's default, `nextval('orders_id_seq'::regclass)`,
/// and nothing more.
fn is_next_of_a_sequence(expression: &str) -> bool {
    expression
        .strip_prefix("nextval('")
        .and_then(|e| e.strip_suffix("'::regclass)"))
        .is_some_and(|sequence| !sequence.contains('\''))
}

/// Whether `value::type_name` is one quoted value and its type, so the
/// type can be left off.
fn plain_cast(value: &str, type_name: &str) -> bool {
    value.len() > 1
        && value.starts_with('\'')
        && value.ends_with('\'')
        && type_name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '_' | '.' | '"'))
}

/// The columns an index is on, in its order, by their own names. None for
/// one on an expression, or on only some of the rows: neither says anything
/// of a column by itself.
fn indexed_columns(index: &Index) -> Option<Vec<Cow<'_, str>>> {
    let (_, keyed) = index.definition.split_once('(')?;
    let (keyed, after) = keyed.split_once(')')?;
    if keyed.contains('(') || after.contains(" WHERE ") {
        return None;
    }
    Some(keyed.split(", ").map(column_named).collect())
}

/// `"placedAt" DESC` is the column placedAt.
fn column_named(part: &str) -> Cow<'_, str> {
    match part.strip_prefix('"').and_then(|p| p.rsplit_once('"')) {
        Some((name, _)) if name.contains('"') => name.replace("\"\"", "\"").into(),
        Some((name, _)) => name.into(),
        None => part.split(' ').next().unwrap_or(part).into(),
    }
}

/// How a column takes part in the table's keys and indexes: what matters
/// most first, and nothing said twice.
#[derive(Debug, Default, PartialEq, Eq)]
struct Keyed {
    primary: bool,
    points: bool,
    said: String,
}

fn keyed(details: &TableDetails, column: &str) -> Keyed {
    // Its place in the index, and the index's columns.
    let within = |kind: IndexKind| {
        details
            .indexes
            .iter()
            .filter(move |index| index.valid && index.kind == kind)
            .filter_map(indexed_columns)
            .filter_map(|columns| {
                let at = columns.iter().position(|c| *c == column)?;
                Some((at, columns))
            })
    };
    let primary = within(IndexKind::Primary)
        .next()
        .map(|(at, columns)| match columns.len() {
            1 => "Primary key".to_owned(),
            all => format!("Primary key, {} of {all}", at + 1),
        });
    let points = details.points_to.iter().filter_map(|to| {
        let at = to.columns.iter().position(|c| **c == *column)?;
        Some(match to.other_columns.get(at) {
            Some(other) => format!("→ {}.{other}", to.other_name),
            None => format!("→ {}", to.other_name),
        })
    });
    // Unique by itself says the most; with others, which they are.
    let unique = || {
        within(IndexKind::Unique)
            .min_by_key(|(_, columns)| columns.len())
            .map(|(at, columns)| {
                let others: Vec<&str> = columns
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| *i != at)
                    .map(|(_, c)| &**c)
                    .collect();
                if others.is_empty() {
                    "Unique".to_owned()
                } else {
                    format!("Unique with {}", others.join(", "))
                }
            })
    };
    // Only an index led by the column finds rows by it alone.
    let indexed = || {
        within(IndexKind::Plain)
            .any(|(at, _)| at == 0)
            .then(|| "Indexed".to_owned())
    };
    let is_primary = primary.is_some();
    let points: Vec<String> = points.collect();
    let named = primary.or_else(unique);
    let points_anywhere = !points.is_empty();
    let said: Vec<String> = named.into_iter().chain(points).collect();
    Keyed {
        primary: is_primary,
        points: points_anywhere,
        said: if said.is_empty() {
            indexed().unwrap_or_default()
        } else {
            said.join(" ")
        },
    }
}

/// How much of a column is empty: only said where it may be.
fn empty(column: &ColumnDetail) -> String {
    match column.null_fraction {
        Some(share) if column.nullable => {
            if share <= 0. {
                "none".to_owned()
            } else {
                units::percent(share)
            }
        }
        _ => String::new(),
    }
}

/// About how many different values it holds.
fn different(column: &ColumnDetail, rows: Option<u64>) -> String {
    match (column.distinct, rows) {
        (Some(Distinct::Count(n)), _) => units::compact(whole(n)),
        (Some(Distinct::Share(share)), _) if share >= 0.99 => "all".to_owned(),
        (Some(Distinct::Share(share)), Some(rows)) => {
            // A share of the rows, said to the nearest whole percent.
            let percent = u128::from(whole(f64::from(share) * 100.));
            let about = u128::from(rows) * percent / 100;
            units::compact(u64::try_from(about).unwrap_or(rows))
        }
        _ => String::new(),
    }
}

/// What the column holds: what is known of it, else the database's own
/// comment.
fn means(column: &ColumnDetail, facts: Option<&Facts>) -> String {
    let said = facts.and_then(|facts| facts.column(&column.name));
    let words = said
        .and_then(|said| said.means.as_ref())
        .map(sequelizer_context::facts::Line::as_str)
        .or(column.comment.as_deref())
        .unwrap_or_default();
    let personal = said.is_some_and(|said| said.personal);
    match (words.is_empty(), personal) {
        (_, false) => words.to_owned(),
        (true, true) => "Personal".to_owned(),
        (false, true) => format!("{}. Personal", words.trim_end_matches('.')),
    }
}

/// The key a column is part of, the table's own marked.
fn key_cell(keyed: Keyed, palette: &Palette) -> AnyElement {
    let ink = palette.work_text;
    if !keyed.primary {
        return words(keyed.said, ink);
    }
    div()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(S1))
        .child(icon(Icon::Key, ICON_SMALL, palette.accent))
        .child(
            div()
                .small()
                .medium()
                .truncate()
                .text_color(rgb(ink))
                .child(keyed.said),
        )
        .into_any_element()
}

fn default_cell(default: Option<&ColumnDefault>, ink: u32) -> AnyElement {
    let said = default.map_or_default(starts_at).into_owned();
    if said == COUNTS_UP {
        words(said, ink)
    } else {
        code(said, ink)
    }
}

/// Which of the columns that aren't always there this table has.
#[derive(Clone, Copy)]
struct Shown {
    default: bool,
    /// A column may be empty, and the server knows how often.
    empty: bool,
    /// The server has counted its values.
    counted: bool,
}

impl Shown {
    fn of(details: &TableDetails) -> Self {
        let any = |holds: fn(&ColumnDetail) -> bool| details.columns.iter().any(holds);
        let counted = any(|c| c.distinct.is_some());
        Self {
            default: any(|c| c.default.is_some()),
            empty: counted && any(|c| !empty(c).is_empty()),
            counted,
        }
    }
}

/// Every column on one line, then the rules rows must keep, which no
/// single column says whole.
pub(super) fn structure(
    details: &TableDetails,
    facts: Option<&Facts>,
    lit: Option<&str>,
    keys: bool,
    palette: &Palette,
) -> Vec<AnyElement> {
    // A column no line fills is left out: less to look past.
    let shown = Shown::of(details);
    let keyed: Vec<Option<Keyed>> = details
        .columns
        .iter()
        .map(|column| keys.then(|| keyed(details, &column.name)))
        .collect();
    // Part of the key and pointing somewhere takes more words than either.
    let both = keyed.iter().flatten().any(|k| k.primary && k.points);
    let cols: Vec<_> = [
        Some(fixed("column", 160.)),
        Some(fixed("type", 130.)),
        Some(fixed("null", 80.)),
        keys.then(|| fixed("key", if both { 240. } else { 190. })),
        shown.default.then(|| fixed("default", 130.)),
        shown.empty.then(|| right("empty", 70.)),
        shown.counted.then(|| right("distinct", 80.)),
        Some(grow("means")),
    ]
    .into_iter()
    .flatten()
    .collect();
    let rows = details
        .columns
        .iter()
        .zip(keyed)
        .map(|(column, keyed)| line(details, (column, keyed), facts, shown, palette))
        .collect();
    let lit = lit.and_then(|lit| details.columns.iter().position(|c| *c.name == *lit));
    let keyless = keys
        && details.about.shape != Shape::Foreign
        && !details.indexes.iter().any(|i| i.kind == IndexKind::Primary);
    let notes = [
        keyless.then_some("This table has no primary key."),
        match (shown.empty, shown.counted) {
            (true, _) => Some("Empty and distinct are the server’s own estimates."),
            (false, true) => Some("Distinct is the server’s own estimate."),
            (false, false) => None,
        },
    ];
    let note = notes.into_iter().flatten().collect::<Vec<_>>().join(" ");
    let note = (!note.is_empty()).then_some(note);
    [Some(flat_table_lit(&cols, rows, lit, note, palette))]
        .into_iter()
        .chain([constraints(details, palette)])
        .flatten()
        .collect()
}

fn line(
    details: &TableDetails,
    (column, keyed): (&ColumnDetail, Option<Keyed>),
    facts: Option<&Facts>,
    shown: Shown,
    palette: &Palette,
) -> Vec<AnyElement> {
    let ink = palette.work_text;
    [
        Some(code(column.name.to_string(), ink)),
        Some(code(short_type(&column.type_name).into_owned(), ink)),
        // Only the exception is marked: "null" on every line says nothing.
        Some(words(if column.nullable { "" } else { "not null" }, ink)),
        keyed.map(|keyed| key_cell(keyed, palette)),
        shown
            .default
            .then(|| default_cell(column.default.as_ref(), ink)),
        shown.empty.then(|| figure(empty(column), ink)),
        shown
            .counted
            .then(|| figure(different(column, details.about.rows), ink)),
        Some(words(means(column, facts), ink)),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The table's rules, by name and as the server writes them: its keys, what
/// happens to them when the other end goes (`ON DELETE CASCADE`), its
/// checks. A column that may not be null has said so on its own line.
fn constraints(details: &TableDetails, palette: &Palette) -> Option<AnyElement> {
    let ink = palette.work_text;
    // Some engines leave a rule nobody named without one.
    let is_named = details.constraints.iter().any(|c| !c.name.is_empty());
    let rows: Vec<Vec<AnyElement>> = details
        .constraints
        .iter()
        .filter(|c| c.kind != ConstraintKind::NotNull)
        .map(|c| {
            let name = is_named.then(|| code(c.name.to_string(), ink));
            let kind = words(c.kind.label(), ink);
            let rule = code(c.definition.to_string(), ink);
            name.into_iter().chain([kind, rule]).collect()
        })
        .collect();
    let cols: Vec<_> = is_named
        .then(|| fixed("constraint", 290.))
        .into_iter()
        .chain([fixed("kind", 110.), grow("every row must keep")])
        .collect();
    (!rows.is_empty()).then(|| flat_table(&cols, rows, None, palette))
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::{ColumnDefault, Distinct, Index, IndexKind, Reference, TableDetails};

    use super::{Shown, different, empty, indexed_columns, keyed, short_type, starts_at};
    use crate::shell::table::ui_tests::{column, orders};

    fn index(definition: &str, kind: IndexKind) -> Index {
        Index {
            name: "i".into(),
            definition: definition.into(),
            statement: "".into(),
            kind,
            constraint: false,
            valid: true,
            bytes: 0,
            scans: None,
            last_used: None,
        }
    }

    fn with(indexes: Vec<Index>, points_to: Vec<Reference>) -> TableDetails {
        TableDetails {
            indexes,
            points_to,
            // The rest of a table, which these tests don't look at.
            ..orders().details().clone()
        }
    }

    fn to(table: &str, columns: &[&str], other: &[&str]) -> Reference {
        let names = |of: &[&str]| of.iter().map(|c| Box::from(*c)).collect();
        Reference {
            constraint: "fk".into(),
            table: table.into(),
            other_schema: "public".into(),
            other_name: table.into(),
            columns: names(columns),
            other_columns: names(other),
            indexed: true,
        }
    }

    #[test]
    fn a_default_reads_as_its_value() {
        let said = |expression: &str| {
            starts_at(&ColumnDefault::Expression(expression.into())).into_owned()
        };
        assert_eq!(said("'other'::text"), "'other'");
        assert_eq!(said("'a::b'::character varying"), "'a::b'");
        assert_eq!(said("1"), "1");
        assert_eq!(said("now()"), "now()");
        // A cast inside a larger expression says something: kept whole.
        assert_eq!(
            said("now() - '1 day'::interval"),
            "now() - '1 day'::interval"
        );
        let generated = ColumnDefault::Generated {
            expression: "(a * 2)".into(),
            stored: false,
        };
        assert_eq!(starts_at(&generated), "= (a * 2)");
    }

    #[test]
    fn what_the_server_numbers_is_auto_increment() {
        let serial = ColumnDefault::Expression("nextval('orders_id_seq'::regclass)".into());
        assert_eq!(starts_at(&serial), "auto increment");
        for always in [true, false] {
            let identity = ColumnDefault::Identity { always };
            assert_eq!(starts_at(&identity), "auto increment");
        }
        // Worked out from a sequence is more than counting up.
        let coded = "'A' || nextval('s'::regclass)";
        assert_eq!(starts_at(&ColumnDefault::Expression(coded.into())), coded);
        let padded = "nextval('s'::regclass) * (10)";
        assert_eq!(starts_at(&ColumnDefault::Expression(padded.into())), padded);
    }

    #[test]
    fn a_long_type_goes_by_its_short_name() {
        for (long, short) in [
            ("timestamp with time zone", "timestamptz"),
            ("timestamp(3) without time zone", "timestamp(3)"),
            ("time with time zone", "timetz"),
            ("character varying(20)", "varchar(20)"),
            ("character varying(20)[]", "varchar(20)[]"),
            ("numeric(12,2)", "numeric(12,2)"),
            // An array's own spelling is left as it is.
            ("timestamp with time zone[]", "timestamp with time zone[]"),
        ] {
            assert_eq!(short_type(long), short);
        }
    }

    #[test]
    fn a_column_says_the_key_it_is_part_of() {
        let table = with(
            vec![
                index("btree (order_id, line)", IndexKind::Primary),
                index("btree (sku)", IndexKind::Unique),
                index("btree (shop, code)", IndexKind::Unique),
                index("btree (placed_at DESC, status)", IndexKind::Plain),
            ],
            vec![to("orders", &["order_id"], &["id"])],
        );
        let said = |name: &str| keyed(&table, name).said;
        assert_eq!(said("order_id"), "Primary key, 1 of 2 → orders.id");
        assert_eq!(said("line"), "Primary key, 2 of 2");
        assert!(keyed(&table, "line").primary);
        assert_eq!(said("sku"), "Unique");
        // Unique only together: never said to be unique by itself.
        assert_eq!(said("code"), "Unique with shop");
        assert_eq!(said("placed_at"), "Indexed");
        // Second in an index: no row is found by it alone.
        assert_eq!(said("status"), "");
        let one = with(vec![index("btree (id)", IndexKind::Primary)], Vec::new());
        assert_eq!(keyed(&one, "id").said, "Primary key");
    }

    /// A key of two columns points each at its own.
    #[test]
    fn each_column_of_a_key_points_at_its_own() {
        let table = with(
            Vec::new(),
            vec![to("lines", &["order_id", "line_no"], &["order", "no"])],
        );
        assert_eq!(keyed(&table, "line_no").said, "→ lines.no");
    }

    /// The server quotes a name with capitals in it, and the key of such a
    /// column went unsaid.
    #[test]
    fn a_quoted_column_has_its_key_too() {
        let table = with(
            vec![index("btree (\"userId\")", IndexKind::Primary)],
            Vec::new(),
        );
        assert_eq!(keyed(&table, "userId").said, "Primary key");
        let of = |definition: &str| {
            indexed_columns(&index(definition, IndexKind::Plain)).map(|columns| {
                columns
                    .into_iter()
                    .map(std::borrow::Cow::into_owned)
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(
            of("btree (\"placedAt\" DESC, b)").unwrap(),
            ["placedAt", "b"]
        );
        assert_eq!(of("btree (\"a\"\"b\")").unwrap(), ["a\"b"]);
        assert_eq!(of("btree (a) INCLUDE (b)").unwrap(), ["a"]);
        // Unique among some rows, or by an expression, isn't the column's.
        assert_eq!(of("btree (email) WHERE (deleted_at IS NULL)"), None);
        assert_eq!(of("btree (lower(email))"), None);
        assert_eq!(of("not an index"), None);
    }

    /// A table where nothing may be null had an empty column named empty.
    #[test]
    fn a_column_no_line_fills_is_left_out() {
        let of = |nullable: bool| {
            let mut id = column("id", "bigint");
            id.nullable = nullable;
            id.null_fraction = Some(0.);
            id.distinct = Some(Distinct::Share(1.));
            let mut table = with(Vec::new(), Vec::new());
            table.columns = vec![id];
            Shown::of(&table)
        };
        assert!(!of(false).empty && of(false).counted && !of(false).default);
        assert!(of(true).empty);
    }

    #[test]
    fn how_much_is_empty_and_how_many_there_are() {
        let mut note = column("note", "text");
        note.nullable = true;
        note.null_fraction = Some(0.25);
        note.distinct = Some(Distinct::Share(0.5));
        assert_eq!(empty(&note), "25 %");
        assert_eq!(different(&note, Some(4_000)), "2 k");
        assert_eq!(different(&note, None), "");
        note.null_fraction = Some(0.);
        assert_eq!(empty(&note), "none");
        // One that can't be empty has said so already.
        note.nullable = false;
        assert_eq!(empty(&note), "");
        note.distinct = Some(Distinct::Count(16.));
        assert_eq!(different(&note, None), "16");
        note.distinct = Some(Distinct::Share(1.));
        assert_eq!(different(&note, None), "all");
    }
}
