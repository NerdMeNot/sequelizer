//! Matching a typed name against names in the database, for "go to
//! anything": how well a name matches (to rank), and which parts of it
//! matched (to highlight). ASCII letters match either case; nothing is
//! allocated to score a name, so a whole catalog can be scored on each
//! keystroke.

use std::ops::Range;

use crate::{Listing, ObjectKind};

/// How well a name matches what was typed: lower is better. The name
/// itself, then names that start with it, then those with a word that
/// starts with it (`order_items` for `items`), then those containing it,
/// then those holding its letters in order, the fewer gaps the better.
#[must_use]
pub fn score(name: &str, query: &str) -> Option<u32> {
    if query.is_empty() {
        return None;
    }
    if name.eq_ignore_ascii_case(query) {
        return Some(0);
    }
    if let Some(at) = find(name, query, 0) {
        let at_word = words(name).any(|start| find(name, query, start) == Some(start));
        return Some(match at {
            0 => 1,
            _ if at_word => 2,
            _ => 3,
        });
    }
    // In order, with gaps: `oi` finds `order_items`. One letter alone
    // would find nearly everything.
    if query.chars().count() < 2 {
        return None;
    }
    let gaps = letters(name, query).map(|spans| spans.len()).ok()?;
    Some(10 + u32::try_from(gaps).unwrap_or(u32::MAX - 10))
}

/// The byte ranges of `name` that matched `query`, for drawing; empty when
/// it doesn't match. Every range starts and ends on a character boundary.
#[must_use]
pub fn matched(name: &str, query: &str) -> Vec<Range<usize>> {
    if query.is_empty() {
        return Vec::new();
    }
    // A word that starts with it reads better than the first place it
    // appears: `items` in `order_items_items`… or `id` in `paid_id`.
    let start = words(name)
        .find(|start| find(name, query, *start) == Some(*start))
        .or_else(|| find(name, query, 0));
    if let Some(start) = start {
        return std::iter::once(start..start + query.len()).collect();
    }
    letters(name, query).unwrap_or_default()
}

/// Where each word of `name` starts: its first character, and each one
/// after `_`, `.`, `(`, a space or a comma.
fn words(name: &str) -> impl Iterator<Item = usize> + '_ {
    std::iter::once(0).chain(
        name.char_indices()
            .filter(|(_, c)| matches!(c, '_' | '.' | '(' | ' ' | ','))
            .map(|(at, c)| at + c.len_utf8())
            .filter(move |at| *at < name.len()),
    )
}

/// The first place at or after `from` where `query` appears in `name`.
fn find(name: &str, query: &str, from: usize) -> Option<usize> {
    let (name, query) = (name.as_bytes(), query.as_bytes());
    let rest = name.get(from..)?;
    rest.windows(query.len())
        .position(|window| window.eq_ignore_ascii_case(query))
        .map(|at| at + from)
}

/// The letters of `query` found in order in `name`, each as early as it
/// can be, joined into ranges; `Err` when one is missing.
fn letters(name: &str, query: &str) -> Result<Vec<Range<usize>>, ()> {
    let mut found: Vec<Range<usize>> = Vec::new();
    let mut rest = name.char_indices();
    for wanted in query.chars() {
        let (at, c) = rest
            .by_ref()
            .find(|(_, c)| c.eq_ignore_ascii_case(&wanted))
            .ok_or(())?;
        let end = at + c.len_utf8();
        match found.last_mut() {
            Some(last) if last.end == at => last.end = end,
            _ => found.push(at..end),
        }
    }
    Ok(found)
}

/// What was typed, split into a schema (or table) and a name when it has
/// a dot: `sales.ord` looks for `ord` in schemas whose name contains
/// `sales`.
#[must_use]
pub fn split(query: &str) -> (Option<&str>, &str) {
    let query = query.trim();
    match query.rsplit_once('.') {
        Some((scope, name)) if !scope.is_empty() => (Some(scope), name),
        _ => (None, query),
    }
}

/// Whether `name` contains `part`, ignoring ASCII case.
#[must_use]
pub fn contains(name: &str, part: &str) -> bool {
    part.is_empty() || find(name, part, 0).is_some()
}

/// One object that matched, and how well.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hit {
    /// Index into [`Listing::objects`].
    pub at: usize,
    pub score: u32,
}

impl Listing {
    /// The objects in every schema whose names match `query`, best first:
    /// by [`score`], then kind (tables before views…), then the shorter
    /// name. At most `limit`. A dotted query narrows by schema.
    #[must_use]
    pub fn search(&self, query: &str, limit: usize) -> Vec<Hit> {
        let (scope, name) = split(query);
        let mut hits: Vec<(Hit, (bool, u8), usize)> = self
            .objects()
            .iter()
            .enumerate()
            .filter(|(_, o)| {
                scope.is_none_or(|scope| {
                    self.schema_at(o.schema)
                        .is_some_and(|s| contains(&s.name, scope))
                })
            })
            .filter_map(|(at, o)| {
                let how_well = if name.is_empty() {
                    // `sales.` lists what is in the schema.
                    scope.map(|_| 5)
                } else {
                    score(&o.name, name)
                }?;
                Some((
                    Hit {
                        at,
                        score: how_well,
                    },
                    // What people made, before what extensions brought.
                    (o.extension.is_some(), kind_rank(o.kind)),
                    o.name.len(),
                ))
            })
            .collect();
        hits.sort_by_key(|(hit, rank, len)| (hit.score, *rank, *len, hit.at));
        hits.truncate(limit);
        hits.into_iter().map(|(hit, _, _)| hit).collect()
    }
}

const fn kind_rank(kind: ObjectKind) -> u8 {
    match kind {
        ObjectKind::Table => 0,
        ObjectKind::View => 1,
        ObjectKind::MaterializedView => 2,
        ObjectKind::ForeignTable => 3,
        ObjectKind::Function => 4,
        ObjectKind::Aggregate => 5,
        ObjectKind::Sequence => 6,
        ObjectKind::Type => 7,
        _ => 8,
    }
}

#[cfg(test)]
mod tests {
    use super::{matched, score, split};
    use crate::{Listing, Object, ObjectKind, Schema};

    #[test]
    fn the_name_itself_beats_a_start_beats_a_word_beats_a_middle_beats_letters() {
        assert_eq!(score("orders", "ORDERS"), Some(0));
        assert_eq!(score("orders", "ord"), Some(1));
        assert_eq!(score("order_items", "items"), Some(2));
        assert_eq!(score("refund(order_id bigint)", "order"), Some(2));
        assert_eq!(score("reorders", "order"), Some(3));
        // `o`, then `i` after it: one run each.
        assert_eq!(score("order_items", "oi"), Some(12));
        assert_eq!(score("order_items", "ordit"), Some(12));
        assert_eq!(score("orders", "x"), None);
        assert_eq!(score("orders", "sx"), None);
        // One letter matches only as a part of the name.
        assert_eq!(score("customers", "z"), None);
        assert_eq!(score("customers", "u"), Some(3));
        assert_eq!(score("customers", ""), None);
    }

    fn one(range: std::ops::Range<usize>) -> Vec<std::ops::Range<usize>> {
        std::iter::once(range).collect()
    }

    #[test]
    fn what_matched_is_given_as_ranges_on_character_boundaries() {
        assert_eq!(matched("order_items", "ITEMS"), one(6..11));
        assert_eq!(matched("paid_orders", "ord"), one(5..8));
        assert_eq!(matched("order_items", "oit"), [0..1, 6..8]);
        assert_eq!(matched("orders", "q"), []);
        // Letters outside ASCII match only themselves, and whole.
        assert_eq!(matched("über_straße", "üs"), [0..2, 6..7]);
        assert_eq!(matched("straße", "ß"), one(4..6));
        assert_eq!(score("Straße", "STRASSE"), None);
    }

    #[test]
    fn a_dot_splits_off_the_schema() {
        assert_eq!(split(" sales.ord "), (Some("sales"), "ord"));
        assert_eq!(split("ord"), (None, "ord"));
        assert_eq!(split(".ord"), (None, ".ord"));
        assert_eq!(split("sales."), (Some("sales"), ""));
    }

    fn listing() -> Listing {
        let schema = |name: &str| Schema {
            name: name.into(),
            owner: "app".into(),
            can_create: true,
            busiest: None,
        };
        let object = |schema, name: &str, kind| Object {
            schema,
            name: name.into(),
            kind,
            detail: None,
            rows: None,
            bytes: None,
            care: None,
            extension: None,
        };
        Listing::new(
            vec![schema("billing"), schema("shop")],
            vec![
                object(0, "invoices", ObjectKind::Table),
                object(0, "order_refunds", ObjectKind::View),
                object(1, "orders", ObjectKind::Table),
                object(1, "order_items", ObjectKind::Table),
                object(1, "order_summary", ObjectKind::View),
                object(1, "orders_id_seq", ObjectKind::Sequence),
                object(1, "reorder", ObjectKind::Function),
            ],
        )
    }

    fn names(listing: &Listing, query: &str, limit: usize) -> Vec<String> {
        listing
            .search(query, limit)
            .iter()
            .map(|hit| {
                let object = &listing.objects()[hit.at];
                let schema = &listing.schema_at(object.schema).unwrap().name;
                format!("{schema}.{}", object.name)
            })
            .collect()
    }

    #[test]
    fn every_schema_is_searched_best_match_first() {
        let listing = listing();
        assert_eq!(
            names(&listing, "orders", 10),
            [
                "shop.orders",
                "shop.orders_id_seq",
                // Its letters in order, after the names that hold it whole.
                "shop.order_items",
                "billing.order_refunds",
                "shop.order_summary",
            ]
        );
        assert_eq!(
            names(&listing, "order", 10),
            [
                // Starts with it: tables (the shorter name first), then
                // views, then the rest; a middle match last.
                "shop.orders",
                "shop.order_items",
                "billing.order_refunds",
                "shop.order_summary",
                "shop.orders_id_seq",
                "shop.reorder",
            ]
        );
        assert_eq!(
            names(&listing, "order", 2),
            ["shop.orders", "shop.order_items"]
        );
    }

    #[test]
    fn a_dotted_query_looks_in_matching_schemas_only() {
        let listing = listing();
        assert_eq!(names(&listing, "bill.ord", 10), ["billing.order_refunds"]);
        assert_eq!(
            names(&listing, "billing.", 10),
            ["billing.invoices", "billing.order_refunds"]
        );
        assert_eq!(names(&listing, "nowhere.ord", 10), Vec::<String>::new());
    }
}
