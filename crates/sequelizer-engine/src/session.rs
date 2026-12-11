//! The person's session as the server holds it between statements.

/// Whether the person's session is inside a transaction they began.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Transaction {
    /// Each statement commits by itself.
    #[default]
    Idle,
    /// Begun and not yet ended: what it changed is seen only here, and the
    /// locks it took are held, until it commits or rolls back.
    Open,
    /// A statement in it failed: the server refuses every statement but a
    /// roll back (or a commit, which rolls back).
    Failed,
}

impl Transaction {
    /// Begun and not ended, failed or not.
    #[must_use]
    pub const fn is_open(self) -> bool {
        matches!(self, Self::Open | Self::Failed)
    }
}
