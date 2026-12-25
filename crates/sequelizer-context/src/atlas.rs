//! Where each fact known about a database came from and where it was
//! checked ([`Mark`], [`Check`]), one fact added to a table's or taken
//! away ([`merged`], [`without`], [`only`]), and what to read to check a
//! fact against the data ([`probes`], [`judge`]).
//!
//! Everything here is worked out on this Mac: nothing is read or sent.

mod edit;
mod mark;
mod probe;

pub use edit::{merged, only, without};
pub use mark::{Check, Ledger, Mark, Source};
pub use probe::{Planned, Probe, Seen, judge, probes};
pub(crate) use probe::{count, number};
