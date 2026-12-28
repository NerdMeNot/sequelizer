# Contributing

Sequelizer is young and changing quickly. For anything larger than a small fix, open an issue first.

## Build and run

You need a Mac with Xcode, [rustup](https://rustup.rs), CMake and Ninja. rustup installs the right Rust by itself.

```sh
scripts/duckdb.sh          # once: builds the DuckDB that is linked in (this takes a while)
cargo run -p sequelizer    # the app
scripts/bundle.sh          # target/Sequelizer.app, from a release build
```

Set `SEQUELIZER_STORE=<a scratch file>` to keep your own connections out of what you try. `scripts/test-servers.sh`,
`test-mysql.sh`, `test-lake.sh` and `test-turso.sh` start databases that don't matter, in Docker.

## Where things are

| Path | What |
|---|---|
| `crates/sequelizer` | The app: views, drawn with [GPUI](https://www.gpui.rs) |
| `crates/sequelizer-engine` | What is true whatever the database: what each can do, results, charts, plans |
| `crates/sequelizer-pg`, `-mysql`, `-lake`, `-sqlite`, `-turso` | A driver each. `-lake` is DuckLake and DuckDB |
| `crates/sequelizer-net` | Reaching a server: TLS, SSH, proxies |
| `crates/sequelizer-sql` | Reading and writing SQL |
| `crates/sequelizer-context`, `-ai` | What a model is told, and the way to every model |
| `crates/sequelizer-store` | Sequelizer's own file |
| `crates/sequelizer-editor` | The editor's text |
| `docs` | The guides. Change them with what they describe |
| `vendor` | Crates we patch, and [why](vendor/PATCHES.md) |

## What a change needs

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

`scripts/check.sh` runs all that GitHub will, on a fresh copy of your last commit.

A driver has tests against real servers too: `--features server-tests`, with the scripts above.

- **Light.** Memory, start-up, size and round trips to the server all count. Read only what a screen shows.
- **Safe.** No `unsafe`. Nothing from outside the program may make it panic: return an error.
- **Few copies.** Borrow before you clone, and say why where a copy is needed.
- **Never block a window.** Queries, files and the network run in the background.
- **Views don't ask which database it is.** They ask what it can do (`Capabilities`).
- **Nothing is written to a person's database** unless they have seen it and said yes.
- Every bug fix comes with the test that would have caught it.
- Ask before adding a dependency: say which features, and why.
- Never put a real database's address, rows or password in an issue, a test or a screenshot.

What you contribute is licensed as the project is: [Apache-2.0](LICENSE).
