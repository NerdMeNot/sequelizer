# Sequelizer: instructions for coding assistants

Sequelizer is a native database client built with GPUI, for macOS first. It opens PostgreSQL 14+,
MySQL 8.0+, MariaDB 10.6+, DuckLake, DuckDB files, SQLite files and Turso. Each is an engine of its own.

**The product's promise is resource efficiency.** Every change is judged on memory, CPU, binary size,
start-up time and the number of round trips it costs. A feature that works but wastes any of those is
not done.

This file holds the rules, and is all that is read in every session. Read the rest when you need it:

| File | Read it |
|---|---|
| `docs/architecture.md` | before changing a file or folder: its entry says what it is for and what was decided. Search it by the file’s own name (`grep -n "kept.rs"`); it is long |
| `docs/trying-the-app.md` | to run the app on test databases, or take a screenshot of a screen |
| `docs/ducklake.md`, `docs/mysql.md`, `docs/turso.md` | before touching that engine |
| `docs/release.md` | to build, sign and publish a release |
| `vendor/PATCHES.md` | before touching `vendor/` or moving GPUI to another version |

Keep them true: a change that makes one of these files wrong corrects it in the same commit.
Keep this one short: what only matters to one part of the code goes in `docs/architecture.md`.

## Before you say you are done

Run these, in this order, from the repository root. All three must pass.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

Linking needs DuckDB's library, built once by `scripts/duckdb.sh` (`fmt`, `check` and `clippy` don't).
CI runs the same three on macOS. It has no database servers, so these run only on your Mac:

| If you touched | Also run |
|---|---|
| `sequelizer-pg` | `SEQUELIZER_PG_PORT=<port> cargo test -p sequelizer-pg --features server-tests`, on each of 5514 to 5518 (`scripts/test-servers.sh` starts them) |
| `sequelizer-mysql` | `SEQUELIZER_MYSQL_PORT=<port> cargo test -p sequelizer-mysql --features server-tests`, on each of 5580, 5584, 5590, 5606, 5612 and 5618 (`scripts/test-mysql.sh`) |
| `sequelizer-net` | both of the above: it is every server's way in |
| `sequelizer-lake` | `cargo test -p sequelizer-lake --features server-tests` (`scripts/test-lake.sh`) |
| `sequelizer-turso`, `sequelizer-sqlite` | `cargo test -p sequelizer-turso --features server-tests` (`scripts/test-turso.sh`; not at the same time as the app's own server tests, which use it too) |
| how a window works with a server | `SEQUELIZER_PG_PORT=<port> cargo test -p sequelizer --features server-tests` (it also uses the MySQL servers on 5584 and 5618) |
| `secrets.rs` | clippy with `-p sequelizer --features keychain` |
| `sequelizer-ai` | clippy and tests with `--features sequelizer-ai/bedrock` |
| what a model is told | `scripts/eval/ask.py`, before and after (it calls a real model and costs money: ask first) |
| start-up, memory or binary size | `scripts/baseline.sh` |
| any dependency | `python3 scripts/licences.py`, and commit `Cargo.lock` |

`SEQUELIZER_TURSO_URL` and `SEQUELIZER_TURSO_TOKEN` point the Turso tests at another server, **which they empty**.
`scripts/licences.py` needs the Windows graph's sources: `cargo fetch --locked --target x86_64-pc-windows-msvc`.

## Toolchain and versions

- Rust 1.100.1 (pinned in `rust-toolchain.toml`), edition 2024, `rust-version` 1.100.1.
  Use nothing newer than the pinned toolchain.
- Read the docs for the version in `Cargo.lock`, not the latest:
  - gpui-pre 0.3.16 (imported as `gpui`; Zed's snapshots, since crates.io's `gpui` stopped at 0.2.2): <https://docs.rs/gpui-pre/0.3.16>,
    with `gpui-pre-platform` 0.3.16 (imported as `gpui_platform`) for `gpui_platform::application()`.
    `open_window` returns a task: a window exists only once it has run (see `windows::new_window`).
  - rig-core 0.47.2: <https://docs.rs/rig-core/0.47.2>
  - rig-bedrock 0.47.2: <https://docs.rs/rig-bedrock/0.47.2>
  - duckdb 1.20001.0 (DuckDB 2.0.1): <https://docs.rs/duckdb/1.20001.0>; DuckLake 1.1: <https://ducklake.select/docs/stable/>
  - thiserror 2.0.21, anyhow 1.0.105, tokio 1.54.1
- If an API you want is not in those docs, it does not exist. Do not guess.

## The shape of the code

| Path | What |
|---|---|
| `crates/sequelizer` | The app: GPUI views and nothing else. `src/shell/` is a work window; its sections are `questions/`, `dashboards/`, `assistant/` (Converse), `meaning/`, `optimise/`, `monitor/`, `lake/` |
| `crates/sequelizer-engine` | What is true whatever the engine: capabilities, results, charts, plans, AI access levels |
| `crates/sequelizer-{pg,mysql,lake,sqlite,turso}` | A driver each: PostgreSQL; MySQL and MariaDB; DuckLake and DuckDB; SQLite; Turso |
| `crates/sequelizer-net` | Reaching a server: TLS, SSH bastions, proxies |
| `crates/sequelizer-sql` | SQL read and written, per dialect. No IO |
| `crates/sequelizer-context` | What the assistant is told. No IO |
| `crates/sequelizer-ai` | The gateway to every model |
| `crates/sequelizer-store` | Sequelizer's own SQLite file |
| `crates/sequelizer-editor` | The text editor's model |

New domain logic goes in a library crate, not in the app.

## Rules

### Ownership: no copies to get past the borrow checker
- Fix a borrow error by borrowing (`&`, `&mut`, a shorter borrow, splitting the
  borrow) or by changing who owns the data. Never with `.clone()`,
  `.to_owned()`, `.to_string()`, `.to_vec()` or `collect()` added just to
  make it compile.
- A copy that is genuinely needed gets a one-line comment saying why.
- Take `&str`, `&[T]` and `&Path`, not `&String`, `&Vec<T>` or `&PathBuf`.
  Take ownership only when the function keeps the value.
- Clone an `Arc` or `Rc` as `Arc::clone(&x)` so a cheap pointer copy never
  looks like a deep one.
- No `'static` or `Box::leak` to end a lifetime error. Add a lifetime parameter
  or own the value.

### Immutability
- Bind with `let`, not `let mut`, unless mutation is the clearest way. Prefer
  shadowing, iterators (`map`, `filter`, `fold`) and expressions (`match`,
  `if` as a value) over mutating a variable.
- Builders and options are taken and returned by value (`fn with_x(self, ..) -> Self`).
- Methods take `&self` unless they really change the value. Clippy's
  `needless_pass_by_ref_mut` is on.
- No interior mutability (`Cell`, `RefCell`, `Mutex`, `RwLock`) to dodge `&mut`.
  If shared mutable state seems necessary, stop and ask, saying who owns it.
- GPUI view state is the one place mutation is expected: change it in an
  event handler, then call `cx.notify()`.

### Safety
- `unsafe_code` is `forbid` for the whole workspace. Do not use `unsafe`. If you
  believe it is required, stop and ask, with the reason and the alternative
  you ruled out.
- No `unwrap`, `expect`, `panic!` or slice indexing on anything that came from
  outside the program (user input, files, the network, Postgres). Return a
  `Result`. Tests may unwrap.
- No `as` casts on outside values: use `try_from`.
- No `let _ =` on a `Result`. Handle it, `?` it, or `.ok()` it with a comment
  saying why the failure does not matter.
- No `todo!()`, `unimplemented!()` or `dbg!()` left in code.

### Design system
- Type comes from `theme::ty` only: the `Type` trait (`.body()`, `.caption()`, `.mono()`, `.semibold()`, `.tabular()`) and its constants. No raw `text_size`, `.text_sm()`, `FontWeight::` or `font_family("…")` outside `theme/`; the `no_raw_type` test enforces it.
- Quiet greys with almost no colour, and one deep pine rail (the person picked it, 2026-12-27, over greys that leaned olive): green says where you are, what can be pressed, or what matters. The `rail_…` colours are for what stands on the rail alone; an icon anywhere else is `muted` or `quiet_ink`. `website/site.css` repeats them.
- Sizes come from `theme::size`, colours from `Palette`, icons from `assets::Icon`. Icons are Phosphor's (MIT, notice in `assets/icons/`): the regular weight, at every size (they sit quietly beside the text; the person asked for gentler icons, 2026-12-12); filled only for Run and Stop. Never draw one by hand or mix in another family. The one exception is an engine's own logo (`assets::engine_logo`, `assets/icons/Engines.txt`; the person asked, 2026-12-22: people know a database by it), drawn only as that engine's mark: white on a pine tile, the same for every engine, and with no tile on the rail, which is pine already. MySQL's is the plain database icon: Oracle's dolphin needs its permission (the person decided, 2026-12-28). Sequelizer's own mark, the striped swift (`ui::mark`: solid under 40 points, where its bars would run together; in the accent, no eye, nothing added), stands on Connections' bar, over the first run's form and on About, never in a workspace, whose mark is the engine's; the app icon is `assets/brand`'s emerald one.
- Fonts: Inter for the interface, JetBrains Mono NL (the cut without ligatures, so code shows exactly what was typed) for code and data, both under the SIL Open Font License with no reserved name (the person picked them, 2026-12-14; the releases' static files, whole: GPUI loads a variable font at its default weight only). Set on each window's root with `.ui()`. Text is drawn without Core Graphics font smoothing (`vendor/PATCHES.md`). Numbers that change in place use tabular figures.
- One scale, each step with one job (the person asked for the audit, 2026-12-25): a page's name is `heading` on every page, a card's or dialog's is `title`, words are `body`, what is pressed is `small`, what is said beside is `caption`; `figure` is for a number that is the answer, never words. Buttons, fields, switches and icon buttons are all `CONTROL` high, so they line up side by side; the small kind is for a list's row, a bar or a popover, never a page. Corners are tight (`RADIUS_SMALL` 2, `RADIUS` 4, `RADIUS_LARGE` 6), a thing inside another never rounder than it; only dots, progress bars and avatars are round. Room between things is `HAIR`, `TIGHT`, `S1`…`S6` or `PAGE`; the `no_odd_room` test refuses bare numbers. A page's name starts `S4` down and a list's search `S3`, in every section.
- No layout shift: a state change never moves what is around it. Motion is small and answers something the person did (`motion.rs`: the one `Refresh` button turns while it reads and ends on a whole turn; "Reading…" waits a quarter of a second before it is said, `soon`). Each ends by itself, nothing animates continuously (idle CPU is budgeted), and none plays where the Mac reduces motion. A page, tab or section never fades in: it is whole in its first frame (faded, each change flashed black; the person saw it, 2026-12-25). One with nothing to show yet leaves the page before it in place for up to 200 ms (`motion.rs`'s `Held`; each page says so by `is_read`, and keeps the keyboard meanwhile), so a change is one frame. Judge a change of page by recording every frame it draws, never from a still.
- What is wider than its place scrolls sideways through `sideways.rs`'s `across`, never `overflow_x_scroll` (GPUI turns a swipe down into one sideways there, and the page moves too): the way a swipe sets off is the way it goes until the fingers lift, and a slant is down. What scrolls both ways itself (the grid, the editor) moves by `one_way`.
- Reading again keeps what is shown until the new read comes: never swap a page for "Reading…" on a refresh.

### Resource efficiency
- Every dependency is added with `default-features = false` and only the
  features used. Say which features and why. Never tokio `full`.
- Heavy, optional integrations sit behind a cargo feature that is off by
  default (Bedrock is the example).
- No work on the UI thread that can block: queries, network calls and file
  IO run on a background executor and hand results back.
- Fetch only what a screen shows: paged reads, `LIMIT`, keyset paging, and
  catalog queries that name their columns.
- Prefer borrowing, `&str`, `Box<str>` and `SmallVec`-style sizes to growing
  `String`s and `Vec`s. Keep error types small (box large variants).
- Startup does no network and no AI work. AI runs only when the person asks.
- The binary budget is 100 MB (`scripts/baseline.sh`; DuckDB is about 60 of it, and the person allows up to 200 for DuckLake, 2026-12-25). Room under it is not an invitation: add bytes only for something people see or use.

### Async
- No blocking calls in `async fn` (`std::thread::sleep`, `std::fs`, heavy loops).
- No `std` lock guard held across `.await`.
- Spawn with a handle you keep, or `detach()` deliberately; never drop a task by accident.

### Dependencies, lints and tests
- No new dependency without asking. Name the crate, the version, the features
  and the reason. Check it with `cargo info <crate>@<version>`.
- No `#[allow]`. An agreed exception is `#[expect(lint, reason = "...")]`.
- Never weaken, skip (`#[ignore]`) or delete a test to make it pass. If a test
  looks wrong, say so.
- Every bug fix comes with the test that would have caught it, including the
  bad input.
- Keep the public API of library crates stable unless the change is the point.

## Engines and surfaces

- Views never match on `Engine`. They read `Capabilities` and hide, or
  explain, what an engine lacks. Version differences (PG 14 vs 16) are
  decided once in `Engine::capabilities`, not in screens.
- Engine-specific code (SQL text, catalog queries, wire drivers) lives in a
  driver crate per engine (`sequelizer-pg` first), behind an engine-neutral API.
- A screen shared by several engines uses words that fit all of them; a
  screen only one engine has uses that engine's own words (schema, role).
- Every screen belongs to one `Surface`. Work: browse, query, chart, explain.
  Lake, Monitor and Optimise only read the server's statistics: what they would
  change opens as SQL in Query.
  No screen changes the server itself: roles, grants, settings, vacuum and
  ending a session are SQL a person runs in Query.

## The AI gateway (sequelizer-ai)

- All model access goes through `sequelizer_ai::Gateway`. Nothing else talks to a
  provider.
- Providers and models come from rig's catalog (`sequelizer_ai::providers()`,
  `sequelizer_ai::models(vendor)`). Do not hard-code provider or model lists.
- A model's thinking is asked for in each provider's own words (`thinking.rs`: Claude leaves it empty unless asked), and has room of its own over the reply's `max_tokens`, as providers count both against one limit. A step with tools asks the provider to keep its prompt, so the next step costs a fraction.
- Two providers are ours, not rig's (`server.rs`, 2026-12-25): `litellm` and `compatible` ("Another server"), any server that speaks OpenAI's API, at the person's address (`address_of` puts it right). `lists` says where a provider's models come from: rig's catalog, the server, or the person. A cost the server states is used; else list prices, where the model goes by its maker's name.
- Never a subscription's sign-in (Claude Pro, Max or Ultra; ChatGPT; Copilot): Anthropic doesn't permit it in other apps, and the others' tokens aren't made to be pasted. `providers()` leaves rig's out.
- Keys come from `secrets` (Sequelizer's secrets file; the Keychain with the
  `keychain` feature) and are passed as `Credential::Key`. Never log, print,
  serialise or store a key anywhere else.
- Bedrock uses the AWS credential chain; we never handle AWS secrets.
- Never send table contents to a model unless the connection's AI privacy
  setting allows it (see the Settings boards).


## AI and the database

- AI is on for a connection only when the app's switch and the connection's own are both on. Off, no request to a model is made and nothing of it is drawn; every screen works without it.
- How far the AI may go is `AiAccess`, set per connection by the person:
  suggest only, read, or draft writes. Production starts at suggest only, and
  raising it needs the database name typed.
- `AiAccess::verdict` decides what to offer. It is not the safety boundary:
  the driver enforces it in the database (a read-only session with
  `statement_timeout` and `lock_timeout`, one statement at a time, checked
  against its plan: server-acting functions and functions defined in the
  database refused, personal columns withheld (the marks people keep in Meaning
  are read from the store just before each read, `assistant.rs`'s `withheld`;
  where they can't be, nothing is read), and the connection's `AiScope`:
  the tables and views planning reached, outside it, refused; the model is
  told only of the tables inside it). Never rely on parsing SQL alone.
- One login per connection: the AI and the person both use the login the
  connection was set up with. Never add a second one;
  any limit on the AI lives inside that connection's session.
- The AI never runs schema changes, grants, settings or maintenance, at any level.
- Where the AI runs nothing, the person may run its query themselves: as them, read-only, audited as theirs. Its rows are the model's to see only once they send them, for that answer alone; that doesn't change what the AI may do on the connection.
- Writes always wait for a person's approval, each one. Every statement the AI
  runs goes to `sequelizer-store`'s audit log.
- Context for the model comes from `sequelizer-context`: catalog facts only. Data
  values (rows, `pg_stats` common values) only if the connection's AI privacy
  setting allows it.

## How to report back

- Paste the full output of any command that failed. Do not summarise compiler errors.
- List every ownership change (`T` to `&T`, a new clone, a new `Arc` or `Rc`) and why.
- List the commands you ran and whether each passed.
- Say what you did not do or could not check.