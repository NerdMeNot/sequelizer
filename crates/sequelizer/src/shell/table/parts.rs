//! What a table has besides its columns, each kind on its own tab: its
//! indexes, and, where it has them, triggers, policies and grants.

use gpui::{AnyElement, IntoElement};
use sequelizer_engine::{
    Index, IndexKind, Partition, Partitions, Privileges, TableDetails, TriggerState,
};

use super::seconds;
use crate::assets::Icon;
use crate::shell::flat::{code, figure, fixed, flat_table, grow, nothing, right, words};
use crate::theme::Palette;
use crate::theme::size::ICON_SMALL;
use crate::ui::icon;
use crate::units;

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
                figure(
                    match index.bytes {
                        0 => String::new(),
                        bytes => units::bytes(bytes),
                    },
                    ink,
                ),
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

// ---- Partitions ----

/// How many are drawn: a table may have thousands, and nobody reads past
/// this. The DDL has them all.
const PARTS_SHOWN: usize = 500;

pub(super) fn partition_name(part: &Partition, ink: u32) -> AnyElement {
    code(part.name.to_string(), ink)
}

/// What the table is split by, and a line for each part. `opens` draws the
/// name of one that is a table of its own.
pub(super) fn partitions(
    split: &Partitions,
    palette: &Palette,
    opens: impl Fn(usize, &Partition) -> Option<AnyElement>,
) -> AnyElement {
    if split.parts.is_empty() {
        return nothing(
            format!("Split by {}, with no partitions yet", split.by),
            "A row can’t be added until there is a partition to keep it.",
            palette,
        );
    }
    let ink = palette.work_text;
    let rows = split.parts.iter().enumerate().take(PARTS_SHOWN);
    let rows = rows
        .map(|(at, part)| {
            let holds = match &part.by {
                Some(by) if part.holds.is_empty() => format!("split again by {by}"),
                Some(by) => format!("{}, split again by {by}", part.holds),
                None => part.holds.to_string(),
            };
            vec![
                opens(at, part).unwrap_or_else(|| partition_name(part, ink)),
                code(holds, ink),
                figure(part.rows.map_or_default(units::compact), ink),
                figure(units::bytes(part.bytes), ink),
            ]
        })
        .collect();
    let count = split.parts.len();
    let more = if count > PARTS_SHOWN {
        format!(" The first {PARTS_SHOWN} are listed; DDL has them all.")
    } else {
        String::new()
    };
    flat_table(
        &[
            fixed("partition", 300.),
            grow("keeps the rows"),
            right("rows, about", 110.),
            right("size", 100.),
        ],
        rows,
        Some(format!(
            "Split by {} into {}.{more}",
            split.by,
            units::count(
                u64::try_from(count).unwrap_or(u64::MAX),
                "partition",
                "partitions"
            ),
        )),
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
        Some(if details.about.owner.is_empty() {
            // Nobody owns a table there, and one may be granted from above.
            "On the table, on its whole database or on every one.".to_owned()
        } else {
            format!(
                "Granted directly on the table; logins get them by being, or belonging to, the \
                 role. Owner: {}.",
                details.about.owner
            )
        }),
        palette,
    )
}

#[cfg(test)]
mod tests {
    use super::how_often;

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
