//! The Atlas: what is understood about a database, shared by all its
//! environments. Where each fact came from and where it was checked
//! ([`Mark`], [`Check`]), the database's areas ([`areas`]), how well it is
//! understood ([`understanding`]), what the names and keys say on their
//! own ([`infer`]), the questions worth asking a person ([`questions`]),
//! and what to read to check a fact against the data ([`probes`]).
//!
//! Everything here is worked out on this Mac from the catalog, the facts
//! and what was kept about them: nothing is read or sent.

mod areas;
mod edit;
mod infer;
mod interview;
mod mark;
mod need;
mod probe;

pub use areas::{Area, areas, title};
pub use edit::{merged, only, without};
pub use infer::infer;
pub use interview::{AT_MOST, Answer, Answered, Asked, Question, answer, questions};
pub use mark::{Check, Ledger, Level, Mark, Source, level};
pub use need::{Need, Needed, TableUnderstanding, Understanding, needs, understanding};
pub use probe::{Planned, Probe, Seen, judge, probes};
pub(crate) use probe::{count, number};
