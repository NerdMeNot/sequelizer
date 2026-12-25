//! Asking for figures in the person's words, read in phases so the model
//! sees only what each phase needs:
//!
//! 1. The model splits the question into parts, in the person's words
//!    ([`split`]): it is sent the question alone.
//! 2. Each part is matched here ([`reading`]) against the team's terms, the
//!    tables, the facts' codes, the values kept for questions ([`values`])
//!    and the calendar ([`period`]). One match settles a part; several are
//!    asked about; none is said plainly. Nothing is guessed.
//! 3. Once settled, the model writes the query from the reading and the
//!    facts of the tables it touches ([`write`]), values named `:v1`…
//!    and filled in here. It may look further first, and what code doubts
//!    about the query or its rows goes back to it ([`doubt`]).
//!
//! A follow-up carries what the conversation settled ([`carried`]): the
//! question before, its reading, its query and what it found.
//!
//! [`glance`] reads a question while it is typed, by lookups alone.
//! No IO: the app does the sending, the planning and the running.

pub mod carried;
pub mod doubt;
pub mod glance;
pub mod nothing;
pub mod overview;
pub mod period;
pub mod propose;
pub mod reading;
pub mod reads;
pub mod shape;
pub mod split;
pub mod text;
pub mod told;
pub mod values;
pub mod write;

pub use carried::{Carried, about_query};
pub use doubt::{
    LAST_LOOK, LOOK_RULES, TRY_RULES, again_request, doubt_request, doubts, same_query,
};
pub use glance::{Glimpse, glance};
pub use period::{Day, Period};
pub use propose::{PROPOSE_RULES, Proposal, as_term, propose_request, read_proposals};
pub use reading::{Ground, Meaning, Outcome, Part, Reading, Role, Source, read};
pub use reads::{rows_read, step_of};
pub use split::{SPLIT_RULES, Split, read_split, split_request};
pub use told::{Describe, asks_to_describe, tells, told_about};
pub use values::{Indexed, Values};
pub use write::{
    SUMMARY_RULES, Unfilled, WRITE_RULES, corrections, fill, fix_request, named, redact, sql_of,
    write_request,
};
