//! What the explorer lists: every object of the Work kinds in one database,
//! read in one catalog query when a connection opens and filtered here,
//! locally, while the person types. Nothing is fetched per keystroke.

use std::ops::Range;

use crate::ObjectKind;

/// A schema (or whatever level objects sit in directly), with what the
/// explorer says when it is empty: who owns it and whether this login may
/// create in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schema {
    pub name: Box<str>,
    pub owner: Box<str>,
    pub can_create: bool,
    /// How often the busiest of its tables that this login may open was
    /// read; `None` when it may open none.
    pub busiest: Option<u64>,
}

/// Why a table wants looking after. It shows as a mark on its row that
/// opens the statement that puts it right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Care {
    /// Over a fifth of its rows are dead and it is large enough to matter.
    Bloat { dead_percent: u8 },
    /// Its oldest transaction id is past the point where the server
    /// forces a vacuum to avoid wraparound.
    Wraparound,
}

/// One object in a schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Object {
    /// Index into [`Listing::schemas`].
    pub schema: u32,
    /// The name as the explorer shows it: a function's carries its
    /// argument types, `order_total(bigint)`, and a trigger's its table,
    /// `stamp on orders`, since names alone repeat.
    pub name: Box<str>,
    pub kind: ObjectKind,
    /// A short fact shown on the right instead of a size: a function's
    /// result type, the changes a trigger runs on, an index's table.
    pub detail: Option<Box<str>>,
    /// The catalog's estimate, for kinds that hold rows; never counted.
    pub rows: Option<u64>,
    pub bytes: Option<u64>,
    pub care: Option<Care>,
    /// The extension that brought it; `None` for one people made.
    pub extension: Option<Box<str>>,
}

/// An object that belongs to the database rather than to a schema (an
/// event trigger), of a kind on the Work surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseObject {
    pub name: Box<str>,
    pub kind: ObjectKind,
    /// A short fact shown on the right: an event trigger's event.
    pub detail: Option<Box<str>>,
}

/// Every object of one database, grouped by schema, then kind, then name;
/// and the database's own objects, by kind, then name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    schemas: Vec<Schema>,
    objects: Vec<Object>,
    in_database: Vec<DatabaseObject>,
}

/// What a filter found, as indices into [`Listing::objects`]: matches of
/// the kind and schema being looked at, then the rest, so a wrong schema
/// or tab never hides the answer.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub here: Vec<usize>,
    pub elsewhere: Vec<usize>,
}

impl Listing {
    /// Objects whose schema index is out of range are dropped.
    #[must_use]
    pub fn new(schemas: Vec<Schema>, objects: Vec<Object>) -> Self {
        let known = u32::try_from(schemas.len()).unwrap_or(u32::MAX);
        let mut objects: Vec<Object> = objects.into_iter().filter(|o| o.schema < known).collect();
        objects.sort_by(|a, b| {
            (a.schema, a.kind.rank(), &a.name).cmp(&(b.schema, b.kind.rank(), &b.name))
        });
        Self {
            schemas,
            objects,
            in_database: Vec::new(),
        }
    }

    /// With the database's own objects, sorted by kind, then name.
    #[must_use]
    pub fn with_database_objects(self, mut objects: Vec<DatabaseObject>) -> Self {
        objects.sort_by(|a, b| (a.kind.rank(), &a.name).cmp(&(b.kind.rank(), &b.name)));
        Self {
            in_database: objects,
            ..self
        }
    }

    /// The database's own objects of one kind, by name.
    #[must_use]
    pub fn in_database(&self, kind: ObjectKind) -> &[DatabaseObject] {
        let start = self
            .in_database
            .partition_point(|o| o.kind.rank() < kind.rank());
        let end = self
            .in_database
            .partition_point(|o| o.kind.rank() <= kind.rank());
        self.in_database.get(start..end).unwrap_or_default()
    }

    #[must_use]
    pub fn schemas(&self) -> &[Schema] {
        &self.schemas
    }

    /// The index of the schema called `name`.
    #[must_use]
    pub fn schema(&self, name: &str) -> Option<u32> {
        let at = self.schemas.iter().position(|s| &*s.name == name)?;
        u32::try_from(at).ok()
    }

    /// The schema at `index`.
    #[must_use]
    pub fn schema_at(&self, index: u32) -> Option<&Schema> {
        self.schemas.get(usize::try_from(index).ok()?)
    }

    /// Every object, in order.
    #[must_use]
    pub fn objects(&self) -> &[Object] {
        &self.objects
    }

    /// The objects of one kind in one schema, by name.
    #[must_use]
    pub fn of(&self, schema: u32, kind: ObjectKind) -> &[Object] {
        self.objects
            .get(self.span(schema, kind))
            .unwrap_or_default()
    }

    /// Where [`Listing::of`]'s objects sit in [`Listing::objects`].
    #[must_use]
    pub fn span(&self, schema: u32, kind: ObjectKind) -> Range<usize> {
        let key = (schema, kind.rank());
        let start = self
            .objects
            .partition_point(|o| (o.schema, o.kind.rank()) < key);
        let end = self
            .objects
            .partition_point(|o| (o.schema, o.kind.rank()) <= key);
        start..end
    }

    /// The index of the object of `kind` called `name` in the schema
    /// called `schema`.
    #[must_use]
    pub fn position(&self, schema: &str, name: &str, kind: ObjectKind) -> Option<usize> {
        let span = self.span(self.schema(schema)?, kind);
        let list = self.objects.get(span.clone())?;
        let at = list.binary_search_by(|o| (*o.name).cmp(name)).ok()?;
        Some(span.start + at)
    }

    /// The object of `kind` called `name` in the schema called `schema`.
    #[must_use]
    pub fn get(&self, schema: &str, name: &str, kind: ObjectKind) -> Option<&Object> {
        self.objects.get(self.position(schema, name, kind)?)
    }

    /// The objects whose names contain `query`, ignoring ASCII case: first
    /// those of `kind` in `schema`, names starting with the query first;
    /// then up to `elsewhere` others, the same kind before other kinds.
    #[must_use]
    pub fn find(&self, query: &str, schema: u32, kind: ObjectKind, elsewhere: usize) -> Found {
        let query = query.trim();
        if query.is_empty() {
            return Found::default();
        }
        let span = self.span(schema, kind);
        let named = |at: &usize, test: fn(&str, &str) -> bool| {
            self.objects.get(*at).is_some_and(|o| test(&o.name, query))
        };
        let mut here: Vec<usize> = span
            .clone()
            .filter(|at| named(at, contains_ignore_case))
            .collect();
        // Stable: within each group, names stay in order.
        let is_brought = |at: &usize| self.objects.get(*at).is_some_and(|o| o.extension.is_some());
        here.sort_by_key(|at| (is_brought(at), !named(at, starts_with_ignore_case)));
        let mut others: Vec<usize> = (0..self.objects.len())
            .filter(|at| !span.contains(at) && named(at, contains_ignore_case))
            .collect();
        others.sort_by_key(|at| {
            let same_kind = self.objects.get(*at).is_some_and(|o| o.kind == kind);
            // What people made comes before what an extension brought.
            (
                is_brought(at),
                !same_kind,
                !named(at, starts_with_ignore_case),
            )
        });
        others.truncate(elsewhere);
        Found {
            here,
            elsewhere: others,
        }
    }

    /// The index of the name nearest to `query` when nothing contains it:
    /// a typo, or a table in another schema. `None` when nothing is near
    /// enough to be a useful guess.
    #[must_use]
    pub fn closest(&self, query: &str) -> Option<usize> {
        let query = query.trim();
        if query.is_empty() {
            return None;
        }
        let limit = (query.len() / 2).max(2);
        self.objects
            .iter()
            .enumerate()
            .filter(|(_, o)| o.kind.rank() < ObjectKind::Function.rank() && o.extension.is_none())
            .map(|(at, o)| (distance(bare_name(&o.name), query), at))
            .filter(|(d, _)| *d <= limit)
            .min_by_key(|(d, _)| *d)
            .map(|(_, at)| at)
    }
}

impl ObjectKind {
    /// The order kinds are listed in.
    const fn rank(self) -> u8 {
        match self {
            Self::Table => 0,
            Self::View => 1,
            Self::MaterializedView => 2,
            Self::ForeignTable => 3,
            Self::Function => 4,
            Self::Aggregate => 5,
            Self::Sequence => 6,
            Self::Type => 7,
            Self::EventTrigger => 8,
            Self::Extension => 9,
            Self::Publication => 10,
            Self::Subscription => 11,
            Self::ForeignServer => 12,
            Self::Trigger => 13,
            Self::Index => 14,
            Self::Event => 15,
        }
    }

    /// Whether it holds rows people browse: the explorer shows a size for
    /// these and opens them on their data.
    #[must_use]
    pub const fn has_rows(self) -> bool {
        matches!(
            self,
            Self::Table | Self::View | Self::MaterializedView | Self::ForeignTable
        )
    }

    /// A stable word for storing it.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Table => "table",
            Self::View => "view",
            Self::MaterializedView => "matview",
            Self::Function => "function",
            Self::Sequence => "sequence",
            Self::Type => "type",
            Self::ForeignTable => "foreign_table",
            Self::Aggregate => "aggregate",
            Self::EventTrigger => "event_trigger",
            Self::Extension => "extension",
            Self::Publication => "publication",
            Self::Subscription => "subscription",
            Self::ForeignServer => "foreign_server",
            Self::Trigger => "trigger",
            Self::Index => "index",
            Self::Event => "event",
        }
    }

    /// The kind stored as `key`.
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        [
            Self::Table,
            Self::View,
            Self::MaterializedView,
            Self::Function,
            Self::Sequence,
            Self::Type,
            Self::ForeignTable,
            Self::Aggregate,
            Self::EventTrigger,
            Self::Extension,
            Self::Publication,
            Self::Subscription,
            Self::ForeignServer,
            Self::Trigger,
            Self::Index,
            Self::Event,
        ]
        .into_iter()
        .find(|kind| kind.key() == key)
    }

    /// The singular, lower case, for "view" beside a row found elsewhere.
    #[must_use]
    pub const fn singular(self) -> &'static str {
        match self {
            Self::Table => "table",
            Self::View => "view",
            Self::MaterializedView => "materialized view",
            Self::Function => "function",
            Self::Sequence => "sequence",
            Self::Type => "type",
            Self::ForeignTable => "foreign table",
            Self::Aggregate => "aggregate",
            Self::EventTrigger => "event trigger",
            Self::Extension => "extension",
            Self::Publication => "publication",
            Self::Subscription => "subscription",
            Self::ForeignServer => "foreign server",
            Self::Trigger => "trigger",
            Self::Index => "index",
            Self::Event => "event",
        }
    }
}

/// A function's name without its arguments.
fn bare_name(name: &str) -> &str {
    name.split_once('(').map_or(name, |(bare, _)| bare)
}

fn starts_with_ignore_case(name: &str, query: &str) -> bool {
    name.as_bytes()
        .get(..query.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(query.as_bytes()))
}

fn contains_ignore_case(name: &str, query: &str) -> bool {
    let query = query.as_bytes();
    query.is_empty()
        || name
            .as_bytes()
            .windows(query.len())
            .any(|window| window.eq_ignore_ascii_case(query))
}

/// Edits (insert, delete, replace) from `a` to `b`, ignoring ASCII case.
pub(crate) fn distance(a: &str, b: &str) -> usize {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    // One row of the table at a time: the row above is all it needs.
    let first: Vec<usize> = (0..=b.len()).collect();
    let last = a.iter().enumerate().fold(first, |above, (i, ca)| {
        let mut row = Vec::with_capacity(above.len());
        row.push(i + 1);
        for (j, cb) in b.iter().enumerate() {
            let replace = above.get(j).copied().unwrap_or(usize::MAX)
                + usize::from(!ca.eq_ignore_ascii_case(cb));
            let delete = above
                .get(j + 1)
                .copied()
                .unwrap_or(usize::MAX)
                .saturating_add(1);
            let insert = row.get(j).copied().unwrap_or(usize::MAX).saturating_add(1);
            row.push(replace.min(delete).min(insert));
        }
        row
    });
    last.last().copied().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::distance;

    #[test]
    fn distance_counts_edits_ignoring_case() {
        assert_eq!(distance("orders", "orders"), 0);
        assert_eq!(distance("Orders", "orders"), 0);
        assert_eq!(distance("ordrs", "orders"), 1);
        assert_eq!(distance("invoices", "invoice_lines"), 5);
        assert_eq!(distance("", "abc"), 3);
    }
}
