//! What the table view shows about one table, in terms every engine with
//! tables can fill: its size, columns, constraints, indexes, the tables it
//! points to and that point to it, triggers, row-level policies and grants.
//! A driver reads them in one round trip; nothing here is counted or
//! scanned.

use std::borrow::Cow;
use std::time::SystemTime;

/// A type by the shorter of its two names, where the server writes the long
/// one: `timestamptz`, `varchar(20)`. The DDL tab keeps the server's own.
#[must_use]
pub fn short_type(name: &str) -> Cow<'_, str> {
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
        .or_else(|| {
            let rest = name.strip_prefix("character(")?;
            Some(Cow::Owned(format!("char({rest}")))
        })
        .unwrap_or(Cow::Borrowed(name))
}

/// Everything the table view's tabs show but Data.
#[derive(Debug, Clone, PartialEq)]
pub struct TableDetails {
    pub about: About,
    pub columns: Vec<ColumnDetail>,
    pub constraints: Vec<Constraint>,
    pub indexes: Vec<Index>,
    /// Foreign keys from this table to others.
    pub points_to: Vec<Reference>,
    /// Foreign keys from other tables (or this one) to this one.
    pub pointed_from: Vec<Reference>,
    pub triggers: Vec<Trigger>,
    /// Whether row-level security is on; `policies` apply only then.
    pub row_security: bool,
    /// What this login may do to the table's rows besides change them.
    pub writes: Writes,
    pub policies: Vec<Policy>,
    pub grants: Vec<Grant>,
    /// What the table's columns, defaults, constraints, triggers and
    /// policies use: types, functions, sequences, other tables.
    pub depends_on: Vec<Dependency>,
    /// What uses the table: views, functions, other tables' keys.
    pub used_by: Vec<Dependency>,
    /// How it is split, where it is.
    pub partitions: Option<Partitions>,
    /// The table it is a partition of, where it is one.
    pub part_of: Option<PartOf>,
}

/// What a partitioned table is split by, and into what.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Partitions {
    /// In the engine's words: `RANGE (seen_at)`.
    pub by: Box<str>,
    /// By name, or in the order the engine keeps them where it has one.
    pub parts: Vec<Partition>,
}

/// One partition of a table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Partition {
    /// The schema it is a table of its own in, where partitions are tables.
    pub schema: Option<Box<str>>,
    pub name: Box<str>,
    /// Which rows it keeps, in the engine's words; empty where the engine
    /// spreads them itself and has none.
    pub holds: Box<str>,
    /// What it is split by again, if it is.
    pub by: Option<Box<str>>,
    /// The catalog's estimate; `None` when never analyzed. Its own
    /// partitions' together, as the size is.
    pub rows: Option<u64>,
    /// With its indexes.
    pub bytes: u64,
}

/// The table a partition is of, and which of its rows this one keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartOf {
    pub schema: Box<str>,
    pub name: Box<str>,
    pub holds: Box<str>,
}

/// One object at the other end of a dependency, and through what.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dependency {
    /// What it is, in the engine's words: `function`, `view`, `type`.
    pub kind: Box<str>,
    /// Its name as the engine writes it: `shop.touch_updated_at()`.
    pub name: Box<str>,
    /// Through which part: `trigger orders_touch`, `column meta`.
    pub via: Box<str>,
}

/// When maintenance last ran on the table, and whether by the server's
/// own daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Maintained {
    pub at: SystemTime,
    pub automatic: bool,
}

/// The table's header: what it is and how big.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct About {
    pub owner: Box<str>,
    pub comment: Option<Box<str>>,
    /// A plain table, a partitioned one (sizes are its partitions'
    /// totals), or a foreign one (no sizes).
    pub shape: Shape,
    /// The catalog's estimate; `None` when never analyzed.
    pub rows: Option<u64>,
    pub heap_bytes: u64,
    pub index_bytes: u64,
    /// Out-of-line storage for large values; zero when there is none.
    pub toast_bytes: u64,
    /// When the index statistics were last reset, if the server knows.
    pub stats_since: Option<SystemTime>,
    /// Rows deleted or updated away and not yet vacuumed, and live rows,
    /// as the server's activity statistics count them.
    pub dead_rows: Option<u64>,
    pub live_rows: Option<u64>,
    pub vacuumed: Option<Maintained>,
    pub analyzed: Option<Maintained>,
    /// Where its files are: `pg_default` unless placed elsewhere.
    pub tablespace: Option<Box<str>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Shape {
    Plain,
    Partitioned,
    Foreign,
}

/// One column, with what the planner's statistics say about its values.
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnDetail {
    pub name: Box<str>,
    pub type_name: Box<str>,
    pub nullable: bool,
    /// The default expression, an identity, or a generated expression.
    pub default: Option<ColumnDefault>,
    pub comment: Option<Box<str>>,
    /// Share of rows that are null, 0 to 1, from the last ANALYZE.
    pub null_fraction: Option<f32>,
    pub distinct: Option<Distinct>,
    /// This login may read it: SELECT on the table, or on the column.
    pub readable: bool,
    /// This login may change it: UPDATE on the table, or on the column.
    pub updatable: bool,
}

impl ColumnDetail {
    /// Whether a person may give it a new value: the login may, and the
    /// server makes it itself (a generated column, an identity always).
    #[must_use]
    pub const fn editable(&self) -> bool {
        self.updatable
            && !matches!(
                self.default,
                Some(ColumnDefault::Generated { .. } | ColumnDefault::Identity { always: true })
            )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ColumnDefault {
    Expression(Box<str>),
    /// `GENERATED ALWAYS AS IDENTITY` (`always`) or `BY DEFAULT`.
    Identity {
        always: bool,
    },
    /// `GENERATED ALWAYS AS (expression)`: kept with the row (`stored`), or
    /// worked out each time it is read (`VIRTUAL`, PostgreSQL 18).
    Generated {
        expression: Box<str>,
        stored: bool,
    },
}

/// How many different values a column holds, as the statistics say.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Distinct {
    /// About this many, however many rows there are.
    Count(f64),
    /// This share of the rows (0 to 1): grows with the table. 1 is unique.
    Share(f32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Constraint {
    pub name: Box<str>,
    pub kind: ConstraintKind,
    /// As the engine writes it: `PRIMARY KEY (id)`.
    pub definition: Box<str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConstraintKind {
    PrimaryKey,
    Unique,
    ForeignKey,
    Check,
    Exclusion,
    NotNull,
}

impl ConstraintKind {
    /// How the Structure tab names it.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::PrimaryKey => "primary key",
            Self::Unique => "unique",
            Self::ForeignKey => "foreign key",
            Self::Check => "check",
            Self::Exclusion => "exclusion",
            Self::NotNull => "not null",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Index {
    pub name: Box<str>,
    /// Method and key, short: `btree (customer_id, placed_at DESC)`.
    pub definition: Box<str>,
    /// The whole statement that makes it, for DDL.
    pub statement: Box<str>,
    pub kind: IndexKind,
    /// Backs a constraint, so dropping it means dropping that.
    pub constraint: bool,
    /// A failed `CREATE INDEX CONCURRENTLY` leaves an invalid index.
    pub valid: bool,
    pub bytes: u64,
    /// Scans since the statistics were reset.
    pub scans: Option<u64>,
    /// When it was last scanned, where the engine records it.
    pub last_used: Option<SystemTime>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IndexKind {
    Plain,
    Unique,
    /// The table's primary key's.
    Primary,
}

/// A foreign key, seen from one end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    pub constraint: Box<str>,
    /// The table at the other end, as the server names it: with its
    /// schema when that is not on the search path.
    pub table: Box<str>,
    /// The other end's schema and name, as they are (not quoted), to read
    /// or open it.
    pub other_schema: Box<str>,
    pub other_name: Box<str>,
    /// This end's columns, in key order.
    pub columns: Vec<Box<str>>,
    /// The other end's columns, in key order.
    pub other_columns: Vec<Box<str>>,
    /// The referencing side has an index whose first column is the key's
    /// first: without one, every delete or key update on the referenced
    /// side scans the referencing table.
    pub indexed: bool,
}

/// Whether this login may add rows to the table and delete them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Writes {
    pub insert: bool,
    pub delete: bool,
}

/// The changes a trigger runs on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fires {
    pub insert: bool,
    /// On an update: of any column when empty, else of these.
    pub update: Option<Box<[Box<str>]>>,
    pub delete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trigger {
    pub name: Box<str>,
    /// `BEFORE UPDATE, each row`.
    pub when: Box<str>,
    pub fires: Fires,
    /// `touch_updated_at()`, schema-qualified when elsewhere.
    pub calls: Box<str>,
    pub state: TriggerState,
    /// The whole statement that makes it, for DDL.
    pub statement: Box<str>,
}

impl Trigger {
    /// Runs in an ordinary session: enabled, or enabled always.
    const fn active(&self) -> bool {
        matches!(self.state, TriggerState::Enabled | TriggerState::Always)
    }

    /// Whether an update of `columns` makes it run.
    #[must_use]
    pub fn fires_on_update(&self, columns: &[&str]) -> bool {
        self.active()
            && self
                .fires
                .update
                .as_ref()
                .is_some_and(|of| of.is_empty() || of.iter().any(|c| columns.contains(&&**c)))
    }

    #[must_use]
    pub const fn fires_on_insert(&self) -> bool {
        self.active() && self.fires.insert
    }

    #[must_use]
    pub const fn fires_on_delete(&self) -> bool {
        self.active() && self.fires.delete
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TriggerState {
    Enabled,
    Disabled,
    /// Fires only in a replica session (`ENABLE REPLICA`).
    Replica,
    /// Fires always, replica or not (`ENABLE ALWAYS`).
    Always,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    pub name: Box<str>,
    /// `ALL`, `SELECT`, `INSERT`, `UPDATE` or `DELETE`.
    pub command: Box<str>,
    /// Permissive policies are or'ed; restrictive ones and'ed.
    pub permissive: bool,
    pub roles: Vec<Box<str>>,
    pub using: Option<Box<str>>,
    pub check: Option<Box<str>>,
}

/// One role's privileges on the table, granted directly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub role: Box<str>,
    pub privileges: Privileges,
    pub owner: bool,
    /// Login roles that hold it through membership, the role itself
    /// first when it can log in.
    pub logins: Vec<Box<str>>,
}

/// The table privileges, as flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Privileges(u8);

impl Privileges {
    pub const SELECT: Self = Self(1);
    pub const INSERT: Self = Self(1 << 1);
    pub const UPDATE: Self = Self(1 << 2);
    pub const DELETE: Self = Self(1 << 3);
    pub const TRUNCATE: Self = Self(1 << 4);
    pub const REFERENCES: Self = Self(1 << 5);
    pub const TRIGGER: Self = Self(1 << 6);

    /// The columns of the Grants tab, in order, with their headings.
    pub const SHOWN: [(Self, &'static str); 6] = [
        (Self::SELECT, "SELECT"),
        (Self::INSERT, "INSERT"),
        (Self::UPDATE, "UPDATE"),
        (Self::DELETE, "DELETE"),
        (Self::TRUNCATE, "TRUNC"),
        (Self::REFERENCES, "REFS"),
    ];

    /// The privilege an engine's name for it stands for: `SELECT`.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        Some(match name {
            "SELECT" => Self::SELECT,
            "INSERT" => Self::INSERT,
            "UPDATE" => Self::UPDATE,
            "DELETE" => Self::DELETE,
            "TRUNCATE" => Self::TRUNCATE,
            "REFERENCES" => Self::REFERENCES,
            "TRIGGER" => Self::TRIGGER,
            _ => return None,
        })
    }

    #[must_use]
    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[must_use]
    pub const fn has(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

impl TableDetails {
    /// How many of each the table has, for the tabs' labels.
    #[must_use]
    pub fn counts(&self) -> TabCounts {
        TabCounts {
            columns: self.columns.len(),
            indexes: self.indexes.len(),
            relations: self.points_to.len() + self.pointed_from.len(),
            triggers: self.triggers.len(),
            policies: self.policies.len(),
            grants: self.grants.len(),
        }
    }

    /// The foreign key `column` is the first column of, for the
    /// Structure tab.
    #[must_use]
    pub fn reference_from(&self, column: &str) -> Option<&Reference> {
        self.points_to
            .iter()
            .find(|r| r.columns.first().is_some_and(|c| **c == *column))
    }
}

/// How many of each the table has, for the tabs' labels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TabCounts {
    pub columns: usize,
    pub indexes: usize,
    pub relations: usize,
    pub triggers: usize,
    pub policies: usize,
    pub grants: usize,
}

/// What a table's DDL script includes beside the table itself: the DDL
/// tab's check boxes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "one check box each, set independently"
)]
pub struct DdlOptions {
    pub constraints: bool,
    pub indexes: bool,
    pub triggers: bool,
    pub comments: bool,
    pub grants: bool,
    /// `CREATE TABLE IF NOT EXISTS`, `CREATE INDEX IF NOT EXISTS`.
    pub if_not_exists: bool,
}

impl Default for DdlOptions {
    /// Everything that makes the table what it is; owner, grants and
    /// `IF NOT EXISTS` are asked for.
    fn default() -> Self {
        Self {
            constraints: true,
            indexes: true,
            triggers: true,
            comments: true,
            grants: false,
            if_not_exists: false,
        }
    }
}

/// A part of a DDL script, which the DDL tab's list jumps to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DdlSection {
    Table,
    Constraints,
    Indexes,
    Triggers,
    /// Row-level security and its policies: always in, as they change
    /// what every query sees.
    Policies,
    Comments,
    Grants,
    /// Last, as each takes what the table has by then.
    Partitions,
}

impl DdlSection {
    pub const ALL: [Self; 8] = [
        Self::Table,
        Self::Constraints,
        Self::Indexes,
        Self::Triggers,
        Self::Policies,
        Self::Comments,
        Self::Grants,
        Self::Partitions,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Table => "Table",
            Self::Constraints => "Constraints",
            Self::Indexes => "Indexes",
            Self::Triggers => "Triggers",
            Self::Policies => "Policies",
            Self::Comments => "Comments",
            Self::Grants => "Owner & grants",
            Self::Partitions => "Partitions",
        }
    }
}

/// A DDL script, and where each of its sections starts and ends, in
/// lines counted from 0.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Script {
    pub text: String,
    /// Each section the script has, in order, with its lines and how
    /// many statements (or, for the table, columns) it holds.
    pub sections: Vec<(DdlSection, std::ops::Range<usize>, usize)>,
}

impl Script {
    #[must_use]
    pub fn line_count(&self) -> usize {
        self.text.lines().count()
    }
}
