//! What the object screens show for kinds other than tables: a view's or
//! materialized view's definition and what it reads, a function's source
//! and who may run it, a schema's sequences and their headroom, a type's
//! values. Facts only; what they mean is the screen's to say.

use crate::ObjectKind;
use crate::table::{Dependency, Index, Trigger};

/// One object's details, by kind.
#[derive(Debug, Clone, PartialEq)]
pub enum ObjectDetails {
    View(ViewDetails),
    Materialized(MatviewDetails),
    Function(FunctionDetails),
    /// Every sequence in the object's schema: their limits only mean
    /// something side by side.
    Sequences(Vec<SequenceInfo>),
    Type(TypeDetails),
    Trigger(TriggerDetails),
    Index(IndexDetails),
    Event(EventDetails),
}

/// An index, on its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexDetails {
    pub index: Index,
    /// The table or kept view it is on, in the index's own schema.
    pub on: Box<str>,
    pub on_kind: ObjectKind,
    pub comment: Option<Box<str>>,
}

/// A trigger, on its own: where it is, and what it does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriggerDetails {
    pub trigger: Trigger,
    /// The table or view it is on, in the trigger's own schema.
    pub on: Box<str>,
    pub on_kind: ObjectKind,
    pub comment: Option<Box<str>>,
    /// The statement that makes the function it calls; `None` where the
    /// trigger holds its own, or the function has no text to show.
    pub runs: Option<Box<str>>,
}

/// Something the server runs by itself at a time (`MySQL`'s events).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventDetails {
    pub owner: Box<str>,
    pub comment: Option<Box<str>>,
    /// `every 1 day, from 2026-01-31 02:00:00`.
    pub schedule: Box<str>,
    /// It is on. The server may still have all of them turned off.
    pub enabled: bool,
    /// The server's scheduler is on, which runs them.
    pub scheduler: bool,
    /// When it last ran, in the server's words.
    pub last_run: Option<Box<str>>,
    /// The whole statement that makes it.
    pub statement: Box<str>,
}

/// A view's column: what it is called and holds, and what the database's
/// own comment says of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewColumn {
    pub name: Box<str>,
    pub type_name: Box<str>,
    pub comment: Option<Box<str>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewDetails {
    pub owner: Box<str>,
    pub comment: Option<Box<str>>,
    /// The query, as the engine prints it back.
    pub definition: Box<str>,
    pub columns: Vec<ViewColumn>,
    /// The tables and views it reads, qualified.
    pub reads: Vec<Box<str>>,
    /// Views, functions and others that use it.
    pub used_by: Vec<Dependency>,
    /// Runs with its owner's rights (the default); `None` where the engine
    /// has no choice to show (PostgreSQL before 15: always the owner's).
    pub runs_as_owner: Option<bool>,
    /// Roles that may read the view but not a table it reads: running as
    /// its owner, the view shows them that table's rows anyway.
    pub exposes: Vec<Exposure>,
}

/// A role that reaches a table only through a view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exposure {
    pub role: Box<str>,
    pub table: Box<str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatviewDetails {
    pub owner: Box<str>,
    pub comment: Option<Box<str>>,
    pub definition: Box<str>,
    pub columns: Vec<ViewColumn>,
    /// The catalog's estimate; `None` when never analyzed.
    pub rows: Option<u64>,
    pub bytes: u64,
    /// Whether it holds rows yet (`WITH NO DATA` leaves it empty).
    pub populated: bool,
    /// A unique index with no predicate or expression: what a concurrent
    /// refresh needs.
    pub unique_index: Option<Box<str>>,
    /// The tables it reads, with their sizes: what a refresh scans.
    pub reads: Vec<(Box<str>, u64)>,
    pub used_by: Vec<Dependency>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Volatility {
    Immutable,
    Stable,
    Volatile,
}

/// How often a function ran, where the server counts it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Calls {
    /// The engine doesn't count them, or says so nowhere it can be read.
    Unknown,
    /// The server isn't counting (`track_functions` is off for its kind).
    NotTracked,
    /// Counted since statistics began or were reset; none yet if absent.
    Counted { calls: u64, total_ms: f64 },
}

/// Where a function looks for the names it uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchPath {
    /// In its own database: nobody can put another in its way.
    Own,
    /// Along a path fixed on the function itself.
    Fixed(Box<str>),
    /// Along whichever its caller has.
    Callers,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FunctionDetails {
    /// `refund_order(order_id bigint)`.
    pub signature: Box<str>,
    /// `function`, `procedure`, `aggregate` or `window function`.
    pub kind: Box<str>,
    pub language: Box<str>,
    pub volatility: Volatility,
    /// Runs with its owner's rights.
    pub security_definer: bool,
    /// What it returns, as written: `void`, `SETOF orders`.
    pub returns: Option<Box<str>>,
    pub owner: Box<str>,
    pub owner_superuser: bool,
    pub comment: Option<Box<str>>,
    /// The whole `CREATE OR REPLACE` statement; `None` for aggregates.
    pub source: Option<Box<str>>,
    /// Anyone may run it: granted to PUBLIC, as it is by default.
    pub public_execute: bool,
    /// The roles granted EXECUTE by name; `None` where that isn't read.
    pub executable_by: Option<Vec<Box<str>>>,
    pub search_path: SearchPath,
    pub calls: Calls,
}

/// One sequence and what it feeds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequenceInfo {
    pub name: Box<str>,
    /// The column it fills, `orders.id`, if one owns it.
    pub column: Option<Box<str>>,
    /// The column is an identity column.
    pub identity: bool,
    /// The type that limits it: the column's, else the sequence's own.
    pub type_name: Box<str>,
    /// The last value handed out; `None` before the first, or when the
    /// login may not read it.
    pub last_value: Option<i64>,
    /// The largest value it can reach: the lower of the sequence's maximum
    /// and the column type's.
    pub limit: i64,
    pub increment: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeShape {
    /// The values, in sort order.
    Enum(Vec<Box<str>>),
    Domain {
        base: Box<str>,
        not_null: bool,
        default: Option<Box<str>>,
        checks: Vec<Box<str>>,
    },
    /// Attribute names and types.
    Composite(Vec<(Box<str>, Box<str>)>),
    Range {
        subtype: Box<str>,
    },
    Other,
}

/// A column whose most common values look like an enum's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Similar {
    /// `orders.status`.
    pub column: Box<str>,
    pub type_name: Box<str>,
    /// How many of the enum's values it holds.
    pub shared: u32,
    /// Common values the enum lacks: `canceled`.
    pub extra: Vec<Box<str>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeDetails {
    pub owner: Box<str>,
    pub comment: Option<Box<str>>,
    pub shape: TypeShape,
    /// Columns (`column orders.status`), views and functions that use it.
    pub used_by: Vec<Dependency>,
    /// For an enum: columns of text that hold the same values.
    pub similar: Vec<Similar>,
}
