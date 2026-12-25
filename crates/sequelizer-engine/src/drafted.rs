//! A write the AI drafted, once the database has said what it would do.

/// What a drafted write does, as the server planned it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Write {
    /// `Insert`, `Update`, `Delete` or `Merge`.
    pub operation: Box<str>,
    /// The table it changes, as the plan names it (`schema.table`).
    pub table: Box<str>,
    /// The planner's estimate of the rows it touches.
    pub estimate: Option<u64>,
    /// The plan, as `EXPLAIN (VERBOSE)` writes it.
    pub plan: Box<[Box<str>]>,
}

/// A drafted write that ran: the plan it ran with, and the rows it touched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wrote {
    pub write: Write,
    pub rows: u64,
}
