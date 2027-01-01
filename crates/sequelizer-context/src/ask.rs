//! Asking for figures in the person's words.
//!
//! 1. The model reads the question itself, beside the tables, what is
//!    known of them and the team's words, and decides what was meant
//!    ([`understand`]): it answers with a line for each thing it decided
//!    and the query, asks back where two readings would differ and nothing
//!    tells which, or answers in words.
//! 2. Code checks and never decides: what a line names must be here
//!    ([`reading`]), a value must be in the data, the planner must take the
//!    query ([`write`]), its totals must not repeat, its rows must not look
//!    wrong ([`doubt`]). Values the conversation has settled are
//!    named `:v1`… and filled in here, never sent again.
//! 3. The person sees how it was read and can change any of it; what they
//!    settle is held to.
//!
//! A follow-up carries what the conversation settled ([`carried`]): the
//! question before, its reading, its query and what it found.
//!
//! [`glance`] reads a question while it is typed, by lookups alone.
//! No IO: the app does the sending, the planning and the running.

pub mod agree;
pub mod bounds;
pub mod carried;
pub mod doubt;
pub mod glance;
pub mod nothing;
pub mod overview;
pub mod period;
pub mod propose;
pub mod reading;
pub mod reads;
pub mod saved;
pub mod shape;
pub mod text;
pub mod told;
pub mod understand;
pub mod write;

pub use agree::same_rows;
pub use carried::{Carried, about_query};
pub use doubt::{
    LAST_LOOK, LOOK_RULES, TRY_RULES, WORDS_CHECK, again_request, doubt_request, doubts,
    same_query, slow_request, too_slow, wrong_request,
};
pub use glance::{Glimpse, glance};
pub use period::{Day, Period};
pub use propose::{as_term, table_called};
pub use reading::{Ground, Meaning, Outcome, Part, Reading, Role, Source};
pub use reads::{rows_read, step_of};
pub use saved::Saved;
pub use told::{Describe, asks_to_describe, tells, told_about};
pub use understand::{
    Answer, Asks, Known, SPAN_RULES, UNDERSTAND_RULES, absent_request, asks_pivot, ends_a_range,
    holds_against, read_answer, understand_request, with_named,
};
pub use write::{
    CHECK_RULES, NEXT_RULES, SUMMARY_RULES, Unfilled, fill, fix_request, may_be_wrong, named,
    redact, split_next, sql_of, why_said, wrong_in,
};
