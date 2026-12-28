//! SQL intelligence for the editor, with no IO: an exact lexer per dialect
//! (whole texts, or line by line for incremental highlighting), statement
//! splitting, and ranked completions from a database's
//! [`sequelizer_context::Catalog`].
//!
//! Each dialect (PostgreSQL's, MySQL's, SQLite's…) is data: one set of rules read by the
//! one lexer, splitter and completer.

pub mod begin;
pub mod behind;
pub mod blanks;
pub mod build;
mod complete;
mod dialect;
mod home;
pub mod keywords;
mod lay_out;
mod learn;
mod lex;
pub mod listed;
mod meant;
mod member;
pub mod narrow;
mod put_back;
mod repeats;
pub mod reshape;
mod scope;
mod split;
mod typed;
mod uses;
mod whole;
pub mod why;
mod word;

pub use complete::{
    Completion, CompletionKind, Completions, complete, path_in, quote_name, quote_name_in,
};
pub use home::without_home;
pub use lay_out::lay_out;
pub use learn::{Learned, LearnedFilter, LearnedJoin, learn};
pub use lex::{
    Highlight, LineState, StringKind, Token, TokenKind, Tokens, highlights, highlights_in,
    lex_line, line_tokens, tokens, tokens_from,
};
pub use meant::{Meant, meant};
pub use member::with_member;
pub use put_back::put_back;
pub use repeats::{Repeat, repeats};
pub use split::{changes_rows, changes_structure, statement_at, statements, unterminated};
pub use typed::{Narrowed, is_sql, is_words, narrowing, without_values};
pub use uses::{absent, called_after, changed_table, tables_in};
pub use whole::{reads_once, rows_starting};
pub use word::{Trial, trial};

/// Which SQL a text is written in. Defined with the engine facts so a
/// connection's `Capabilities` can name it.
pub use sequelizer_engine::Dialect;
