//! What a table is made of, each kind on its own tab: its columns, its
//! indexes, and, where it has them, triggers, policies and grants.

use std::fmt::Write as _;

use gpui::{AnyElement, IntoElement};
use sequelizer_context::facts::Facts;
use sequelizer_engine::{
    ColumnDefault, ColumnDetail, ConstraintKind, Index, IndexKind, Privileges, TableDetails,
    TriggerState,
};

use super::seconds;
use crate::assets::Icon;
use crate::shell::flat::{
    code, figure, fixed, flat_table, flat_table_lit, grow, nothing, right, words,
};
use crate::theme::Palette;
use crate::theme::size::ICON_SMALL;
use crate::ui::icon;
use crate::units;

// ---- Structure ----

/// What a column starts at, in the few words a list has room for.
fn starts_at(default: &ColumnDefault) -> String {
    match default {
        ColumnDefault::Expression(expression) => {
            // `'other'::text` starts at 'other': its type is beside it.
            match expression.rsplit_once("::") {
                Some((value, type_name)) if plain_cast(value, type_name) => value.to_owned(),
                _ => expression.to_string(),
            }
        }
        ColumnDefault::Identity { .. } => "numbered".to_owned(),
        ColumnDefault::Generated(expression) => format!("= {expression}"),
    }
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

/// Whether the column is the table's key, or part of it, and where it
/// points: "Key", "To orders", "Unique".
fn key(details: &TableDetails, column: &ColumnDetail) -> String {
    let holds = |kind: IndexKind| {
        details.indexes.iter().any(|index| {
            index.kind == kind && index_columns(index).split(", ").any(|c| *c == *column.name)
        })
    };
    let mut said = String::new();
    if holds(IndexKind::Primary) {
        said.push_str("Key");
    }
    for reference in &details.points_to {
        if reference.columns.contains(&column.name) {
            let join = if said.is_empty() { "To " } else { ", to " };
            write!(said, "{join}{}", reference.other_name).ok(); // a String takes every write
        }
    }
    if said.is_empty() && holds(IndexKind::Unique) {
        said.push_str("Unique");
    }
    said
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

/// Every column on one line, then the rules rows must keep, which no
/// single column says.
pub(super) fn structure(
    details: &TableDetails,
    facts: Option<&Facts>,
    lit: Option<&str>,
    keys: bool,
    palette: &Palette,
) -> Vec<AnyElement> {
    let ink = palette.work_text;
    // A column no line fills is left out: less to look past.
    let any_default = details.columns.iter().any(|c| c.default.is_some());
    let mut cols = vec![
        fixed("column", 170.),
        fixed("type", 210.),
        fixed("required", 110.),
    ];
    if any_default {
        cols.push(fixed("starts at", 130.));
    }
    if keys {
        cols.push(fixed("key", 150.));
    }
    cols.push(grow("means"));
    let rows = details
        .columns
        .iter()
        .map(|column| {
            let mut cells = vec![
                code(column.name.to_string(), ink),
                code(column.type_name.to_string(), ink),
                // Only the exception is marked: "Yes" on every line says nothing.
                words(if column.nullable { "" } else { "Yes" }, ink),
            ];
            if any_default {
                cells.push(code(column.default.as_ref().map_or_default(starts_at), ink));
            }
            if keys {
                cells.push(words(key(details, column), ink));
            }
            cells.push(words(means(column, facts), ink));
            cells
        })
        .collect();
    let lit = lit.and_then(|lit| details.columns.iter().position(|c| *c.name == *lit));
    let columns = flat_table_lit(&cols, rows, lit, None, palette);
    let rules: Vec<Vec<AnyElement>> = details
        .constraints
        .iter()
        .filter(|c| matches!(c.kind, ConstraintKind::Check | ConstraintKind::Exclusion))
        .map(|c| {
            vec![
                code(c.name.to_string(), ink),
                code(c.definition.to_string(), ink),
            ]
        })
        .collect();
    let mut lists = vec![columns];
    if !rules.is_empty() {
        lists.push(flat_table(
            &[fixed("rule", 340.), grow("every row must keep")],
            rules,
            None,
            palette,
        ));
    }
    lists
}

// ---- Indexes ----

/// What an index is on: its columns alone for the usual kind, the whole
/// definition for any other.
fn index_columns(index: &Index) -> &str {
    index
        .definition
        .strip_prefix("btree (")
        .and_then(|columns| columns.strip_suffix(')'))
        .unwrap_or(&index.definition)
}

/// How often something counted `times` in `seconds` happens: "640 a day",
/// "Never", or the plain count while the counters are younger than a day.
fn how_often(times: u64, seconds: Option<u64>) -> String {
    const DAY: u64 = 86_400;
    match seconds {
        _ if times == 0 => "Never".to_owned(),
        Some(seconds) if seconds >= DAY => {
            let daily = times.saturating_mul(DAY) / seconds;
            if daily == 0 {
                "Less than once a day".to_owned()
            } else {
                format!("{} a day", units::grouped(daily))
            }
        }
        _ => format!("{} so far", units::grouped(times)),
    }
}

pub(super) fn indexes(details: &TableDetails, now: u64, palette: &Palette) -> AnyElement {
    if details.indexes.is_empty() {
        return nothing(
            "No indexes".to_owned(),
            "Every query on this table reads all of it. That’s fine while it is small.",
            palette,
        );
    }
    let ink = palette.work_text;
    let counted = details
        .about
        .stats_since
        .map(|at| now.saturating_sub(seconds(at)));
    let rows = details
        .indexes
        .iter()
        .map(|index| {
            let kind = match (index.valid, index.kind) {
                (false, _) => words("not finished", palette.danger),
                (true, IndexKind::Plain) => words("", ink),
                (true, IndexKind::Unique) => words("unique", ink),
                (true, IndexKind::Primary) => words("unique, key", ink),
            };
            let read = index
                .scans
                .map_or_default(|scans| how_often(scans, counted));
            vec![
                code(index.name.to_string(), ink),
                code(index_columns(index).to_owned(), ink),
                kind,
                figure(units::bytes(index.bytes), ink),
                figure(read, ink),
            ]
        })
        .collect();
    flat_table(
        &[
            fixed("index", 260.),
            grow("on"),
            fixed("", 110.),
            right("size", 90.),
            right("read", 160.),
        ],
        rows,
        None,
        palette,
    )
}

// ---- Triggers, policies, grants ----

pub(super) fn triggers(name: &str, details: &TableDetails, palette: &Palette) -> AnyElement {
    if details.triggers.is_empty() {
        return nothing(
            format!("No triggers on {name}"),
            "Nothing runs when its rows change, beyond the statement itself.",
            palette,
        );
    }
    let rows = details
        .triggers
        .iter()
        .map(|t| {
            let (state, ink) = match t.state {
                TriggerState::Enabled => ("enabled", palette.muted),
                TriggerState::Disabled => ("disabled", palette.warning),
                TriggerState::Replica => ("replica only", palette.muted),
                TriggerState::Always => ("always", palette.muted),
            };
            vec![
                code(t.name.to_string(), palette.work_text),
                words(t.when.to_string(), palette.work_text),
                code(t.calls.to_string(), palette.work_text),
                words(state, ink),
            ]
        })
        .collect();
    flat_table(
        &[
            fixed("trigger", 220.),
            fixed("when", 220.),
            grow("calls"),
            fixed("state", 100.),
        ],
        rows,
        None,
        palette,
    )
}

pub(super) fn policies(name: &str, details: &TableDetails, palette: &Palette) -> AnyElement {
    if details.policies.is_empty() {
        return if details.row_security {
            nothing(
                format!("Row-level security is on for {name}, with no policies"),
                "Only the owner and roles that bypass row security see any rows. Every other \
                 role sees an empty table until a policy lets it in.",
                palette,
            )
        } else {
            nothing(
                format!("Row-level security is off for {name}"),
                "Every role with SELECT sees every row. That’s normal for a service table. If \
                 you turn it on with no policies, everyone except the owner and roles that \
                 bypass it sees nothing, so add a policy first.",
                palette,
            )
        };
    }
    let rows = details
        .policies
        .iter()
        .map(|p| {
            let roles: Vec<&str> = p.roles.iter().map(|r| &**r).collect();
            vec![
                code(p.name.to_string(), palette.work_text),
                words(p.command.to_string(), palette.work_text),
                words(
                    if p.permissive {
                        "permissive"
                    } else {
                        "restrictive"
                    },
                    palette.muted,
                ),
                words(roles.join(", "), palette.work_text),
                code(
                    p.using.as_deref().unwrap_or("").to_owned(),
                    palette.work_text,
                ),
                code(
                    p.check.as_deref().unwrap_or("").to_owned(),
                    palette.work_text,
                ),
            ]
        })
        .collect();
    let note = if details.row_security {
        "Row-level security is on: permissive policies are or’ed, restrictive ones and’ed."
    } else {
        "Row-level security is off, so these policies don’t apply until it is turned on."
    };
    flat_table(
        &[
            fixed("policy", 180.),
            fixed("command", 80.),
            fixed("kind", 90.),
            fixed("roles", 150.),
            grow("using"),
            grow("with check"),
        ],
        rows,
        Some(note.to_owned()),
        palette,
    )
}

pub(super) fn grants(details: &TableDetails, palette: &Palette) -> AnyElement {
    let mut cols = vec![fixed("role", 200.)];
    cols.extend(Privileges::SHOWN.iter().map(|(_, label)| fixed(label, 64.)));
    cols.push(grow("login roles that get it"));
    let rows = details
        .grants
        .iter()
        .map(|g| {
            let role = if g.owner {
                format!("{} (owner)", g.role)
            } else if &*g.role == "PUBLIC" {
                "PUBLIC (everyone)".to_owned()
            } else {
                g.role.to_string()
            };
            let mut cells = vec![code(role, palette.work_text)];
            cells.extend(Privileges::SHOWN.iter().map(|(privilege, _)| {
                if g.privileges.has(*privilege) {
                    icon(Icon::Check, ICON_SMALL, palette.ok).into_any_element()
                } else {
                    words("·", palette.muted)
                }
            }));
            let logins: Vec<&str> = g.logins.iter().map(|l| &**l).collect();
            cells.push(words(logins.join(", "), palette.work_text));
            cells
        })
        .collect();
    flat_table(
        &cols,
        rows,
        Some(format!(
            "Granted directly on the table; logins get them by being, or belonging to, the \
             role. Owner: {}.",
            details.about.owner
        )),
        palette,
    )
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::ColumnDefault;

    use super::{how_often, starts_at};

    #[test]
    fn a_default_reads_as_its_value() {
        let said = |expression: &str| starts_at(&ColumnDefault::Expression(expression.into()));
        assert_eq!(said("'other'::text"), "'other'");
        assert_eq!(said("'a::b'::character varying"), "'a::b'");
        assert_eq!(said("1"), "1");
        assert_eq!(said("now()"), "now()");
        // A cast inside a larger expression says something: kept whole.
        assert_eq!(said("nextval('s'::regclass)"), "nextval('s'::regclass)");
        assert_eq!(
            said("now() - '1 day'::interval"),
            "now() - '1 day'::interval"
        );
        assert_eq!(
            starts_at(&ColumnDefault::Identity { always: true }),
            "numbered"
        );
    }

    #[test]
    fn an_index_is_read_so_often_a_day() {
        let day = 86_400;
        assert_eq!(how_often(0, Some(day)), "Never");
        assert_eq!(how_often(127_428, Some(7 * day)), "18,204 a day");
        assert_eq!(how_often(3, Some(30 * day)), "Less than once a day");
        // Counted for an hour, or nobody knows since when: only the count.
        assert_eq!(how_often(1_200, Some(3_600)), "1,200 so far");
        assert_eq!(how_often(1_200, None), "1,200 so far");
    }
}
