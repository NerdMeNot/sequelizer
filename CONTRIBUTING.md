# Contributing

Sequelizer is young and changing quickly. For anything larger than a small fix, open an issue first.

## Set up

You need a Mac with Xcode, [rustup](https://rustup.rs), CMake and Ninja. Then:

```sh
scripts/duckdb.sh          # once: builds the DuckDB that is linked in (this takes a while)
cargo run -p sequelizer
```

To try it on databases that don't matter, see [docs/trying-the-app.md](docs/trying-the-app.md). The test
servers run in Docker, and `SEQUELIZER_STORE=<a scratch file>` keeps your own connections out of it.

## Before you open a pull request

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

[AGENTS.md](AGENTS.md) has the rules the code is held to, for people and AI assistants alike, and the
server tests each driver needs. [docs/architecture.md](docs/architecture.md) says where things live and why.

- Every bug fix comes with the test that would have caught it.
- Ask before adding a dependency: say which features, and why.
- Never put a real database's address, rows or password in an issue, a test or a screenshot.

What you contribute is licensed as the project is: [Apache-2.0](LICENSE).
