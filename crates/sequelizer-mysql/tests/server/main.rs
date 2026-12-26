//! Against a real server: `scripts/test-mysql.sh` starts them, and
//! `SEQUELIZER_MYSQL_PORT` says which.
#![cfg(feature = "server-tests")]
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test helper that fails is a failed test"
)]

mod ai;
mod asked;
mod asked_of_the_server;
mod common;
mod connected;
mod table;
