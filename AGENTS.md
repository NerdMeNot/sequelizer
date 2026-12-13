# Sequelizer: instructions for coding assistants

Sequelizer is a native database client built with GPUI. macOS (Apple silicon
and Intel) is the first target. PostgreSQL 14+ is the first engine; MySQL,
MariaDB, SQLite, Turso, Snowflake, ClickHouse and possibly non-SQL engines may
follow. The design is the storyboard canvas (see README); a screen is built
from its board.

**The product's promise is resource efficiency.** Every change is judged on
memory, CPU, binary size, start-up time and the number of round trips it costs.
A feature that works but wastes any of those is not done.

## Before you say you are done

Run these, in this order, from the repository root. All three must pass.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

If you touched `secrets.rs`, also run clippy with `-p sequelizer --features keychain`.
If you touched `sequelizer-ai`, also run clippy and tests with `--features sequelizer-ai/bedrock`.
If you touched `sequelizer-pg`, also run its server tests against every supported
PostgreSQL major, 14 to 18 (`SEQUELIZER_PG_PORT=<port> cargo test -p sequelizer-pg --features server-tests`
for each of ports 5514 to 5518; see `crates/sequelizer-pg/tests/server.rs` for the servers they expect).
CI has no database servers, so this runs only locally.
CI runs the same commands on macOS. Commit `Cargo.lock` with any dependency change, and run `python3 scripts/licences.py` (Help › Licences: one file per platform, each build including its own; it needs the Windows graph's sources, `cargo fetch --locked --target x86_64-pc-windows-msvc`).

## Toolchain and versions

- Rust 1.100.1 (pinned in `rust-toolchain.toml`), edition 2024, `rust-version` 1.100.1.
  Use nothing newer than the pinned toolchain.
- Read the docs for the version in `Cargo.lock`, not the latest:
  - gpui-pre 0.3.16 (imported as `gpui`; Zed's snapshots, since crates.io's `gpui` stopped at 0.2.2): <https://docs.rs/gpui-pre/0.3.16>,
    with `gpui-pre-platform` 0.3.16 (imported as `gpui_platform`) for `gpui_platform::application()`.
    `open_window` returns a task: a window exists only once it has run (see `windows::new_window`).
  - rig-core 0.47.2: <https://docs.rs/rig-core/0.47.2>
  - rig-bedrock 0.47.2: <https://docs.rs/rig-bedrock/0.47.2>
  - thiserror 2.0.21, anyhow 1.0.105, tokio 1.54.1
- If an API you want is not in those docs, it does not exist. Do not guess.

## Where things live

| Path | What |
|---|---|
| `crates/sequelizer` | The app binary: GPUI views only. Errors are `anyhow`. The SQL editor view is `src/editor/`: it draws only the lines in view and re-lexes only lines an edit reached. |
| `crates/sequelizer/src/{io,db,local}.rs` | The app's threads: `io` is the one tokio runtime (all database IO), `db::Connection` is a task per connection that views talk to, `local` owns Sequelizer's own SQLite file. Views never block on any of them. |
| `crates/sequelizer/src/grid/` | The results grid: draws visible cells only, pages through a server cursor within a 16 MiB cache, each long value (text, JSON, bytea, arrays…) cut to 4,096 characters on the server so a page of 256 rows never brings whole documents; selection (`selection.rs`, spreadsheet keys) copies as tab-separated text. |
| `crates/sequelizer/src/{windows,frame,launcher,checks}.rs` | `windows`: the app's windows. Each holds one database connection completely, as an IDE's window holds one project (the person decided, 2026-12-13); a window holding none is Home (⇧⌘H, New Window ⇧⌘N). Opening a saved connection brings its window forward or opens one of its own, and a Home window left idle closes; the app quits when the last window closes. `windows::open_saved`, `show_launcher`, `show_settings` and the rest find the right window. `frame`: a window's pages: Home or its connection's workspace (`Shell`), and Settings, Keyboard Shortcuts and Licences, which come over the window in front with a bar to go back (esc); closing the workspace (⇧⌘W, its last tab) closes the window, or turns the last one into Home; light or dark is the app's, every window follows. `arrive`: Home's one box (the Arriving boards' R1, R2, R5): a URL, key=value or `host:port` read into its parts as typed (`sequelizer-pg`'s `read_address`), the password asked in place (kept by Sequelizer or asked each time), an environment guessed from the names (`Protection::guess`; production confirmed by typing the database's name, or Not production); Connect connects first and saves only once the server accepts it; a failure is checked step by step in place (`checks`), nothing saved. `launcher`: Home's page: Open now, then the databases (most recently used first), each a row with its environments as pills pressed to open them; beside it the database picked, one card per environment (address, server, TLS, what the assistant may do; Edit, Duplicate, Open or Show) and what was last run on the one picked; the first run (no Welcome: straight to connecting) and the form (a server on this Mac starts with TLS off; the name follows the database until one is typed). `checks`: the stepwise Test screen. |
| `crates/sequelizer/src/{settings/,ai.rs}` | `settings`: the Settings page (⌘,), its AI section: providers, a check before anything is kept, a model per job, the monthly limit; `settings/environments.rs` is Settings › Environments (the person's environments: renamed in place, reordered, added before the first protected one, removed when empty, a kind and a colour each; leaving protected asks for the environment's name), `settings/access.rs` is AI access and AI privacy per saved connection (raising production asks for the database's name), `settings/login.rs` the AI's own login (an Admin action: run it, or copy it for a DBA). `ai`: the app's side of `sequelizer-ai` (keys in and out of the Keychain, the check and the assistant's steps on the IO runtime). |
| `crates/sequelizer/src/{shell/assistant.rs,shell/assistant/,ai_reader.rs}` | The assistant (⌘I, the title bar's Assist, ⌘K's last row): the "Looking at" tray (in Admin, the page and what was counted on it, never a query's text), links to other screens (`sequelizer-context`'s `Place`: an answer's `[Open …](sequelizer:admin/sessions)` becomes a button the person presses, a table only if the catalog has it, Admin's pages only where the connection has Admin; it never moves anyone by itself), SQL it writes for the person lists rows with `LIMIT 100` unless they ask for everything (then it points to Export), and never gains a LIMIT in an inline edit of their own statement; the turn loop (at most 8 steps, each reply streamed into the panel as it arrives), the catalog tools and `facts` (a table's facts on the columns asked for) run here, reads and plans through `ai_reader` (the AI's own connection, opened on first use: its own login where one is set up, else the person's, always read-only), each statement audited, spend recorded. `assistant/ask.rs` and `assistant/ask/` answer a question for figures in phases (the model splits it; each part is matched on this Mac against terms, facts, kept values and the catalog, a part read several ways asked about; a word that matches nothing is given a meaning to propose, from a small vocabulary on this Mac (`sequelizer-context`'s `ask::propose`: sales → a money column, customers → their table) or else named by the model and checked against the catalog, a value also against the data through the AI's session (`sequelizer-pg`'s `values::value_probe`, audited, nothing of it sent); the first is assumed and shown as a dashed chip the person presses to change (what was assumed is offered first, with the others and Something else…; a measure confirmed this way becomes the team's term in the database's facts, `ask::as_term`, never a value), and only a word nothing fits is asked about; a follow-up is sent the turn before it (`ask::Carried`: its question, reading, query with values as `:v1`, and what it found), shown as "Continuing: …" over the question box; the model writes the query with values as `:v1`, filled in here and never sent; the planner checks it, at most twice more with its words redacted; it waits for Run, or at suggest only is opened in a query tab; the rows drawn in their shape, decided by code (`ask::shape`: one figure large, with its change on the period before where the query's dates are plain (`Period::before`, `moved_to`: read once more, audited, `ask/flow/compare.rs`), a breakdown as bars, a series as columns with points far from the rest marked; `ask/view/shape.rs`); a few sentences on the rows, answer first, only where AI privacy sends rows, told what code noticed (highest, lowest, the total where it adds up, the change, the unusual points) so the model never adds figures itself), drawn briefly by `ask/view.rs` (a chip row, one line of steps, cards that come in once), with what the composer's words mean here shown above it as they are typed (`sequelizer-context`'s `ask::glance`, no tokens); an overview of one table ("give me an overview of orders", `ask::overview`) is laid out by code instead (`ask/flow/profile.rs`: rows and time span, rows a month, its main breakdowns, columns often empty, from three audited reads through the AI's session, sampled on a large table, personal columns left out; drawn by `ask/view/overview.rs` with questions to ask next, and a few sentences on what stands out only where AI privacy sends rows); a question that isn't for figures goes to the turn loop. `assistant/view.rs` draws it (the turns in a list that draws only those in view and follows the newest words while the person is at the end; streamed words drawn a share a frame, a query or a table only once whole, `sequelizer-context`'s `drawable`; an answer's steps in one line, the newest while it works and "Worked for 4 s · 3 steps" after, opened on a press; working words shine while drawn); `assistant/again.rs` asks the newest question again (Retry, or Edit to ask it another way): each answer is a version of the turn, ‹ 2 / 3 › moves between them, the conversation goes on from the one shown and the thread on disk keeps it in the turn's place; `assistant/edit.rs` is the inline edit (⇧⌘I, or a failed run's Fix it: a bar in room the editor makes above the statement, its change put in place as one edit and drawn by `editor/proposal.rs`, added lines on green and removed ones struck through, kept with ⌘↵ or undone with esc; the bar plans the change on the person's connection and says what it does, offers common changes before anything is typed, and an answer's SQL is added below the query tab's statements by Add to Query N); `assistant/keep.rs` is "Keep this for next time?" (after a follow-up that corrects an answer, the person's words become a warning in the table's facts, on the columns they name and cut to one line, said first to reach every environment); what it knew says for each text whether it is ahead of this server or out of date here; `assistant/thread.rs` keeps each finished turn in the store (a thread: questions, steps, answers, never rows) and reopens one; `assistant/thread_view.rs` is the thread as a tab (the panel's expand button: the whole conversation in a centred reading column, drawn as a list, with the panel's question box, and the thread's facts); `shell/conversations.rs` is the rail's Chats (every conversation on this database, by day, searched by first question, reopened in the panel or forgotten). explain_analyze waits for the person in the turn (Allow once, Allow for this thread, Deny) before the query runs to be timed. `assistant/writes.rs` is drafted writes (at draft-writes, each INSERT/UPDATE/DELETE an answer drafts waits for the person: Try it, rolled back, off production; Approve… plans it and says what it changes and about how many rows, then Run it runs it (on production once the database's name is typed; after a trial, only if it changes as many rows), in the window's own session, audited with who approved it; reopened conversations' writes are shown as SQL, never run from the panel). |
| `crates/sequelizer/src/shell/{admin.rs,admin/}` | The Admin surface (the rail's Admin, ⇧⌘A switches Work and Admin): it takes the place of the list and the tabs, with its pages listed beside the rail (`admin/nav.rs`: each marked with what its last read found to do), on a connection of its own opened as the window's login and kept while Work is shown; Work's tabs wait as they were, and SQL it opens lands in a new Work tab. Sessions and locks (`admin/sessions.rs`): chains of waits, cancel and end shown as their SQL, a timeout to prevent the next one, each confirmed (`admin/confirm.rs`: the database's name on production) and audited; read every 2 s only while drawn. This login's access (`admin/access.rs`): each area's access for the login, read from its grants, and the grant that would give the rest; a login without rights still opens Admin and is told what it misses in place. Admin may sign in as another login than Work's (`admin/signin.rs`: one saved for the same server, or one typed, kept in the Keychain only for a saved connection). The overview (`admin/home.rs`: four figures and what needs an admin, most urgent first; read every 10 s while drawn). Health (`admin/health.rs`: where the database spends its time, since reset or over a day, week or month measured from readings kept on this Mac; vacuum and freeze, replication, reads; read every 60 s while drawn; a statement opens in a query tab). Maintenance (`admin/maintenance.rs`: jobs with their SQL and lock, each run on a connection of its own as Admin's login, with progress and Stop, one at a time). Server settings (`admin/server.rs`: worth a look, changed, all; reload settings changed by `ALTER SYSTEM` and a reload, restart ones only copied). Roles and access (`admin/roles.rs`: the roles, read when opened and after a change; who can read each column of a table, personal ones in red, with a narrower grant drafted into a query tab, never run; row security's policies, and the rows a role sees counted as it, read-only and rolled back, audited; `admin/newrole.rs`: the new-role form beside the exact SQL it runs, the password sent only as a SCRAM verifier, only groups this login may grant offered, Copy SQL for a ticket when it can't create roles). Work screens link here (the Overview's blocking line opens Sessions), never act. |
| `crates/sequelizer/src/shell/table/knowledge.rs` | A table's Knowledge sub-tab, the one a table opens on: one set of facts per table for the whole database (all its environments; kept under `database_key(group)`, an unsaved connection's under its label), never free text: what a row is, one row per, still used, rows to leave out, each column's meaning, unit, currency, time zone, codes, personal and don't-use, warnings tied to columns, joins the catalog lacks, each line at most 140 characters (`sequelizer-context`'s `facts`, kept as YAML in the knowledge text). Drawn as a sheet (`table/knowledge/sheet.rs`), edited on a form (`table/knowledge/form.rs`, ⌘S keeps a new version, a wrong field marked in place), with how each other environment has the table from its cached catalog. Fill in with AI (`table/knowledge/draft.rs`: the card before anything is sent says what is read, from the catalog alone or this environment's rows, as which login and about how many tokens, and warns that what it learns from a shared environment's rows travels to the protected ones; the assistant drafts facts in `shell/assistant/draft.rs`, the read audited, and they wait as a proposal kept or undone a field at a time, ⌘↵, esc), Tell the AI something (a sentence it turns into facts), each version with its field changes against today's and Bring back. Facts naming a column the table lost are marked, aren't sent, and can be moved to a new column or removed. Text written before facts stays readable, with Turn into facts. Read from Sequelizer's own file only; nothing from the database. |
| `crates/sequelizer/src/shell/grouping.rs` | A work window's database: the title bar's switcher (this database's environments and replicas in pipeline order; one pressed opens or shows its workspace, with the tab's SQL in a new tab, unrun), and "This looks like orders" (a saved connection standing alone, compared with the catalogs cached for the others: Add, or Keep separate, which never asks again). |
| `crates/sequelizer/src/shell/database.rs` | The database's own tab (the explorer's database menu, About <database>; ⌘K's What's known about this database; the switcher's Compare environments): Environments, its environments and replicas in pipeline order, each opened in its workspace, and the tables that differ between them, from the catalogs last cached on each (`sequelizer_context::drift`: on its way, or only on the last environment); Knowledge (`database/known.rs`), each table's columns described and its facts set against every environment's columns; the database's own facts (`database/about.rs`: times, money, test data to leave out, the team's terms as SQL, on a form), each schema's facts (`database/schemas.rs`: what it holds, whether its tables are left out of answers, up to five notes; `sequelizer-context`'s `facts::SchemaFacts`, kept as the knowledge of the schema's name with no table, sent with questions that pick its tables and always when it is left out; reached from the explorer's schema menu, About <schema>), and Try a question (the tables a question would pick, why, and which facts would go, worked out on this Mac). Reads only Sequelizer's own file. |
| `crates/sequelizer/src/shell/explorer.rs` | The explorer beside the rail: scope bar, filter, kind tabs, pins, the flat list. Reads `Connection::objects` (one catalog round trip) once per connection; everything after is local. |
| `crates/sequelizer/src/shell/` | A work window: title bar (its connection name opens `places.rs`: every saved database with its environments as pills, one pressed opens it here; All connections, New connection…, Disconnect), rail (SQL, Database: the database's own tab, Saved, History, Chats, Admin), rail, connection list, query tabs (one connection, one server cursor: the tab that ran last owns it), the results panel's header, the rail's History (`history.rs`: every statement run here, searchable; a click shows the whole statement in a card over the editor, added to the end of the query tab without touching what is there, or opened in a new tab), saved SQL (`saved.rs`), status bar. |
| `crates/sequelizer/src/secrets.rs` | Passwords and AI keys. For now (the person asked, 2026-12-13: the Keychain asked again after every build) they are kept in Sequelizer's own secrets file beside the store (`<store>.secrets`, mode 0600, written whole and moved into place under a lock file), as other database apps do with their keychain off; the Keychain (Security.framework) and Windows' Credential Manager stay behind the off-by-default `keychain` feature, to come back once the app is signed with a stable Team ID. Never logged and never in the SQLite store. A saved connection's password comes from where the person picks on the form (`connections/password.rs`: kept by Sequelizer, or asked each time in the window and never kept; resolved on the IO thread by `db::Credentials::of`). Nothing outside the app is read for it (no `.pgpass`, environment variables or commands; a connection saved with one of those is asked for instead), and nothing is discovered (no port scans, no Docker): files come in only where genuinely needed (TLS certificates, SSH keys, a CSV to import, `~/.aws` for Bedrock), never `.env`; a saved one the server wants and doesn't have is asked for in the window once and kept. |
| `crates/sequelizer/src/theme/` | The design system's values: `Palette` (light and dark), `ty` (the type table) and `size` (bars, controls, radii, spacing). |
| `crates/sequelizer/src/{ui,assets,sql_text,markdown}.rs` | `ui`: the shared pieces (buttons, icon buttons, key chips, badges, tooltips). `assets`: the icons (SVG masks on one 16px grid, compiled in; each tab's mark is its kind's icon in the explorer's colour for that kind) and the bundled fonts. `sql_text`: SQL outside the editor, coloured as the editor colours it. `markdown`: an answer's words, set for reading. |
| `crates/sequelizer-engine` | Engine-neutral facts: engines, supported versions, Admin's sessions and chains of waits (`admin`), Health's facts and the span arithmetic over kept readings (`health`), what a change to a statement does to its plan (`plan::Effect`), roles, who can see a table, row security and a new role's checks (`roles`), `Capabilities` (including the engine's SQL `Dialect`), `Surface`, `AiAccess`, and environments' kinds (`Protection`: protected, shared, personal, which decide what is confirmed and what the AI may do, never an environment's name) and colours (`Hue`, red protected's alone). |
| `crates/sequelizer-context` | What the assistant is told about a database: `Catalog`, `facts` (a table's and the database's facts: bounded lines, read and written as a strict YAML subset with no dependency, checked against the table, diffed a field at a time, rendered with only the columns a question touches; `facts::form` the forms' fields), `knowledge` (a text's diff a change at a time, the columns it was written against and what changed since, its 4 k-token share), `select` (tables a question needs, packed to a token budget, ranked with their facts' words; `picks` says why each went), `Brief` (the preamble: rules, tray, tables, the screens it may link to), `Place` (those screens), the assistant's tools and their catalog answers, `result_text`, `parts` (an answer's words and SQL). No IO. |
| `crates/sequelizer-pg` | PostgreSQL: connect (TLS checked against the Keychain), version check, catalog into `sequelizer-context`, catalog fingerprint, `AiSession`, the AI's read-only session (reads and EXPLAIN plans; personal columns withheld, redacted or the query refused, decided from the plan in `personal.rs`), `AiSession::explain_analyze` (a timed plan: run read-only and rolled back after the same checks as a read, personal columns included), the AI's own login (`plan_ai_login`, `AiServer`, which refuses a login that can do more than read), the Admin surface's reads and actions (`admin.rs`: sessions and waits, cancel and end, this login's access; `upkeep.rs`: what needs freezing, vacuuming or analysing, the jobs and their progress; `settings.rs`: settings with defaults and reasons, `ALTER SYSTEM`; `health.rs`: statement statistics, tables to vacuum or freeze, replication and reads; `roles.rs`: roles, who can read a table's columns and through what, policies, counting rows as a role, a new role planned and created in one transaction), and drafted writes (`drafted.rs`: planned first, refused unless the plan's top is Insert/Update/Delete/Merge and it calls no server-acting or database-defined function, run with timeouts, never inside the person's transaction). Async on tokio. |
| `crates/sequelizer-store` | Sequelizer's own SQLite file: history (searchable), audit log (append-only), table knowledge (one text per table and one per database, every version with who changed it, and the change the AI proposes waiting for a person; the old memory notes became each table's first text), cached catalogs, Health's statement readings, the person's environments (named as their team names them, in pipeline order, each of one kind; a saved connection is in one), and databases (`Group`: the saved connections that are one database's environments and replicas; each connection is in exactly one, never joined by name alone). Blocking: call it off the UI thread. |
| `crates/sequelizer-editor` | The text editor's model, no dependencies: buffer, multiple cursors, undo, input-method ranges. Knows nothing of SQL or drawing. |
| `crates/sequelizer-sql` | SQL intelligence per dialect, no IO: lexer (whole text or line by line), statement splitting, completions from a `Catalog`. A dialect is data: one `Rules` value in `src/dialect/<dialect>.rs`, read by one shared lexer, splitter and completer. Add a dialect there, never as `if dialect == …` in shared code. |
| `crates/sequelizer-ai` | The AI gateway over rig. Library: errors are its own `thiserror` enum. |
| `crates/sequelizer-ai/examples/ask.rs` | Try a model from the terminal. |
| `vendor/` | Upstream crates we patch (`gpui-pre`: windows open at once; `gpui-pre-apple`: no font smoothing), wired in by `[patch.crates-io]`; each patch is in `vendor/PATCHES.md`. |
| `crates/sequelizer/assets/licences.txt` | Help › Licences: every notice the app ships, written by `scripts/licences.py` from the dependency graph. Run the script after any dependency change (`licences_are_current` fails until you do). |

New domain logic goes in a library crate under `crates/`, not in the app.
Tests that use only the public API go in that crate's `tests/`.

## Trying the app

- `scripts/test-servers.sh` starts every supported PostgreSQL major in Docker, with TLS and `pg_stat_statements` preloaded: 14 to 18 on ports 5514 to 5518 (`SEQUELIZER_PG_VERSIONS="14 18"` starts only those); `stop` removes them.
- `SEQUELIZER_DEV_PG=host:port:user:database[:off|require|verify]` connects at start. The password is the secrets file's (account `dev`); `SEQUELIZER_DEV_PASSWORD` gives it for one run.
- `SEQUELIZER_DEV_RUN=<sql>` puts a statement in the editor and runs it; `SEQUELIZER_DEV_RUN2=<sql>` then runs another in a second tab once the first succeeds.
- `SEQUELIZER_DEV_SAVED=<id>` opens that saved connection's workspace, from Connections, once the list loads. For one whose password is asked each time, or a saved one not kept yet, `SEQUELIZER_DEV_ASKED=<password>` types it in the window's box and presses Connect once (a saved one is then kept in the secrets file beside a scratch `SEQUELIZER_STORE`).
- `SEQUELIZER_DEV_DARK=1` starts in dark, for screenshots.
- `SEQUELIZER_DEV_BACKGROUND=1` opens the windows without taking the keyboard: use it for any screenshot run while someone is at the Mac. They float above other windows as panels (a window behind others isn't drawn, so a capture of it shows the first frame); find them by pid at any window layer, not only layer 0.
- `SEQUELIZER_DEV_RUN_ALL=1` runs every statement of `SEQUELIZER_DEV_RUN`, as ⌘⇧↵ does. `SEQUELIZER_DEV_COMMANDS=1` makes `SEQUELIZER_DEV_FIND` open ⌘K instead of ⌘P. `SEQUELIZER_DEV_EXPLAIN=plan|run` plans `SEQUELIZER_DEV_RUN` instead, as ⌘E or ⌘⇧E does; `SEQUELIZER_DEV_PLAN_COMPARE=1` shows two plans side by side as soon as there are two.
- `SEQUELIZER_DEV_SHORTCUTS=1` opens the Keyboard Shortcuts window (Help menu) at start; `SEQUELIZER_DEV_LICENCES=1` opens Help › Licences.
- `SEQUELIZER_DEV_ASSIST=1` starts with the assistant open; `SEQUELIZER_DEV_COMPOSE=<text>` types into its question box without asking (`\n` a new line); `SEQUELIZER_DEV_ASK=<question>` asks it once the catalog is read (`<question>||<follow-up>` asks a second in the same thread) (it calls the answers model: point Settings at a local server, as for `SEQUELIZER_DEV_AI_PRESS`, and use a scratch `SEQUELIZER_STORE`). With `SEQUELIZER_DEV_PG`, `SEQUELIZER_DEV_ENV` decides what it may do (unset is production's: suggest only), and `SEQUELIZER_DEV_AI_ACCESS=suggest|read|draft-writes` sets it (never on production). `SEQUELIZER_DEV_WRITE=try|run|try,run` then presses Try it, Approve… then Run it, or both, on the answer's first drafted write: `run` changes the database, so use a scratch one. `SEQUELIZER_DEV_EDIT_AI=<instruction>` opens the inline edit (⇧⌘I) on the active statement and asks it (a trailing `!` keeps the result); `SEQUELIZER_DEV_FIX=1` presses a failed run's Fix it; an empty `SEQUELIZER_DEV_EDIT_AI=` only opens the bar. `SEQUELIZER_DEV_APPLY=1` presses Add to Query N on the answer's first SQL. `SEQUELIZER_DEV_ASK_PICK=<n>|year:<month>` presses the nth choice of a part read several ways, or says when the year starts (it writes the database's facts: use a scratch `SEQUELIZER_STORE`); `SEQUELIZER_DEV_ASK_RUN=1` presses Run once the query waits for it. `SEQUELIZER_DEV_ASK_DOUBT=1` presses the first assumed chip once the query waits (then `SEQUELIZER_DEV_ASK_PICK=1` confirms it, which writes a term: use a scratch `SEQUELIZER_STORE`). `SEQUELIZER_DEV_THREAD=1` shows the asked question in the thread tab; `SEQUELIZER_DEV_AGAIN=retry|edit|edit:<words>[,back]` presses Retry or Edit on the first answer, or asks it in those words, and `,back` shows the first version once the second is in (it calls the answers model again); `SEQUELIZER_DEV_REOPEN=1` opens the newest kept thread; `SEQUELIZER_DEV_TIMING=once|thread|deny` answers an explain_analyze request three seconds after it is shown. `SEQUELIZER_DEV_GO=1` presses the answer's first link to another screen. `SEQUELIZER_DEV_REMEMBER=<schema.table>:<note>` adds a line to that table's knowledge, which goes with questions about it. `SEQUELIZER_DEV_KEEP=1` presses Keep on "Keep this for next time?" as soon as a follow-up's answer finishes (with `SEQUELIZER_DEV_ASK=<question>||<correction>`; it writes the table's text, so use a scratch `SEQUELIZER_STORE`). `SEQUELIZER_DEV_DRAFT=1` (with `SEQUELIZER_DEV_CLICK=<table>`) opens the Knowledge tab's draft card; `catalog!` or `values!` presses Draft from that source (it calls the answers model: use a local server). `SEQUELIZER_DEV_FACTS=edit|history|note:<text>` opens the facts form, History, or tells the AI that (the last calls the answers model). `SEQUELIZER_DEV_TRY=<question>` types it into Database › Knowledge's Try a question.
- `SEQUELIZER_DEV_THEN=home|settings|shortcuts` shows that page of the window four seconds after start (to see moving between pages, e.g. after `SEQUELIZER_DEV_SAVED`).
- `SEQUELIZER_DEV_SETTINGS=ai|add|add:<vendor>|provider:<vendor>|pick:<job>|access|privacy|environments|login:<id>` opens Settings at start on that page (`<job>` is `answers`, `review` or `memory`; `<id>` a saved connection, which `login:` connects to: give `SEQUELIZER_DEV_PASSWORD` so it doesn't read the Keychain). `SEQUELIZER_DEV_AI_RAISE=<id>:<level>|<id>:rows` asks for that change on a saved connection, and `SEQUELIZER_DEV_AI_CONFIRM=<name>` types the database name and presses Allow. Never press Run or Copy on the login page unattended: both create a login on the server and keep its password. With `add:`, `SEQUELIZER_DEV_AI_KEY=<key>` types a key in and `SEQUELIZER_DEV_AI_PRESS=check` presses Check and add: that sends one request to the provider, so use a local server (Ollama on 11434) or a key meant for testing. Use a scratch `SEQUELIZER_STORE`: a passing check keeps the provider, and a typed key goes to the Keychain.
- `SEQUELIZER_DEV_ADMIN=1` opens Admin's overview once the explorer's listing is read; `=health|sessions|maintenance|settings|access|roles|who|newrole|rls` opens that page instead (`SEQUELIZER_DEV_ADMIN_TABLE=<schema.table>` asks Who can see about that table) (`SEQUELIZER_DEV_ADMIN_SPAN=day|week|month` picks Health's span). `SEQUELIZER_DEV_ADMIN_RUN=<n>` asks to run Maintenance's job n (from 1), `set:<name>[=<value>]` asks to change a setting (on Server settings), `create` asks to create the statement statistics (on Health; `create!` creates them: drop them again on the demo); `role:<name>[:<group>]` fills New role and asks to create it (`!` creates it: drop the role afterwards), `ticket:<name>[:<group>]` fills it and presses Copy SQL for a ticket (it writes the clipboard: save and restore it), `count:<role>` counts the first secured table's rows as that role (on Row security), `draft` presses Draft a narrower grant once Who can see… answers; `SEQUELIZER_DEV_ADMIN_STOP=<seconds>` presses a running job's Stop that long after it starts; a trailing `!` presses the button: it vacuums a real table or changes the server's configuration, so use a scratch table and reset the setting (`ALTER SYSTEM RESET …; SELECT pg_reload_conf()`). `SEQUELIZER_DEV_ADMIN_END=<pid>|blocker|prevent` then asks to end that session (the head of the first chain), or opens the timeout for the head's login, and a trailing `!` presses the button (typing the database's name on production): it ends a real session or changes a role, so seed a scratch one. `SEQUELIZER_DEV_ADMIN_LOGIN=<login>:<password>` opens Admin's sign-in with them typed (a trailing `!` presses Sign in); from a `SEQUELIZER_DEV_PG` window nothing goes to the Keychain.
- `SEQUELIZER_DEV_OVERVIEW=1` opens the database's Overview once the explorer's listing is read; `SEQUELIZER_DEV_DATABASE=1` opens its Environments (`=knowledge` its Knowledge, `=schema:<name>` that schema's form) (a saved connection in a database: with `SEQUELIZER_DEV_SAVED`, `SEQUELIZER_DEV_PASSWORD` gives the password so no Keychain is read). A table opens on Structure and reads no rows until Data is shown (Data's own switches below open on Data). `SEQUELIZER_DEV_SUBTAB=profile|data|…` opens a table on that sub-tab (with `SEQUELIZER_DEV_CLICK=<table>`).
- `SEQUELIZER_DEV_SAVE=<name>` saves the active tab's SQL under that name once the Saved list is read (`?` opens the naming box instead); `SEQUELIZER_DEV_FORGET=1` asks to forget the newest; `SEQUELIZER_DEV_SIDE=saved|history|conversations` starts on the Saved list or History; `SEQUELIZER_DEV_HISTORY_PICK=<n>` shows History's nth statement (from 1) in its card once read, and `SEQUELIZER_DEV_HISTORY_PRESS=add|open` presses Add or Open in new tab. Use a scratch `SEQUELIZER_STORE` *file* path for these.
- The explorer, once its listing is read: `SEQUELIZER_DEV_SCHEMA=<schema>`, `SEQUELIZER_DEV_KIND=<kind key>` (`table`, `view`, `matview`, `function`, `sequence`, `type`, …), `SEQUELIZER_DEV_FILTER=<text>`, `SEQUELIZER_DEV_PEEK=1`, `SEQUELIZER_DEV_MENU=database|schema|kinds|places` (`places`: the title bar's connection menu), `SEQUELIZER_DEV_CLICK=<name>` (clicks that object once), `SEQUELIZER_DEV_FIND=<text>` (opens ⌘P with that typed).
- A table's Data: `SEQUELIZER_DEV_DATA_FILTER=<column>[:<value>[!]]` opens the filter editor on that column (with that value typed; a trailing `!` applies it; `~` in place of `:` picks "contains"). `SEQUELIZER_DEV_CELL=<row>:<column>` peeks at that cell once it is drawn (rows count from 1); `SEQUELIZER_DEV_PEEK_PRESS=open|here|filter` then presses that button. `SEQUELIZER_DEV_SEE_READABLE=1` shows the columns a login may read without asking (connect as `sqz_ro` on the demo database to see it). `SEQUELIZER_DEV_EDIT=<row>:<column>=<value>;<row>:-` makes those edits once the rows are drawn (`\N` is NULL, `-` deletes the row); `SEQUELIZER_DEV_REVIEW=1` then opens the commit dialog. `SEQUELIZER_DEV_ENV=production|staging|development|local` (a starting environment's name) marks a `SEQUELIZER_DEV_PG` connection with that environment (production asks for its name to commit). `SEQUELIZER_DEV_DATA_OPEN=export|export:<file>|row|copy-as|menu|import:<file>|import!:<file>` opens the Export dialog (`export:` writes CSV to that file without the save panel), the new-row form, the Copy as menu, the grid's right-click menu, or the Import dialog on that file (`import!:` presses Check too) once the rows come.
- `SEQUELIZER_DEV_ARRIVE=<text>[!]` types into Home's one box on a first run (an empty `SEQUELIZER_STORE`); a trailing `!` presses Connect, which saves the connection once it connects.
- `SEQUELIZER_DEV_OPEN=<url>` opens the connection screen with that URL typed in; `SEQUELIZER_DEV_PRESS=test|save|connect` then presses the button. `SEQUELIZER_DEV_SSH=user@host:port[:keyfile]` fills the SSH tunnel tab (the URL's host is then the database as the bastion sees it; `SEQUELIZER_DEV_SSH_PASSPHRASE` types the key file's passphrase; `scripts/test-servers.sh` starts a bastion on 127.0.0.1:2222 with its key in `target/test-ssh/`). Saved connections' passwords are in the secrets file under service `dev.sequelizer.connection`, account `connection-<id>`.
- `SEQUELIZER_STORE=<path>` puts Sequelizer's own file elsewhere (default `~/Library/Application Support/Sequelizer/`).
- `scripts/eval/ask.py --store <base.db> [--runs 3] [--model anthropic/…]` asks the assistant's golden questions (`scripts/eval/questions.tsv`, on sqz_demo) of the real app, a fresh copy of the store each time, presses Run, and scores what it ran against golden SQL by code; each question ends steady, flaky or failing, with the tokens and cost. By hand only, never in CI: it calls the store's answers model (a cloud one costs money and reads its key from the Keychain).
- `scripts/dev-signing.sh` (only for a build with the `keychain` feature) signs the app with your Apple Development certificate (Xcode › Settings › Accounts: a free Apple ID's Personal Team, then Manage Certificates… › Apple Development), and `cargo run` does it for you (`.cargo/config.toml`'s runner). macOS ties a Keychain item to an app's Team ID when it has one and to the build's hash when it hasn't (ad hoc or self-signed), so without the certificate every rebuild asks again for each item. Launch a built binary by hand after `scripts/dev-signing.sh sign target/debug/sequelizer`; without the certificate it does nothing.
- `scripts/baseline.sh [--grid]` measures binary size, first frame, idle memory and CPU (and the 1M-row grid) against budgets. Run it before merging anything that could move them; it needs a logged-in Mac, not CI.
- The app's own server tests: `SEQUELIZER_PG_PORT=<port> cargo test -p sequelizer --features server-tests`, on each of 5514 to 5518.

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
- Sizes come from `theme::size`, colours from `Palette`, icons from `assets::Icon`. Icons are Phosphor's (MIT, notice in `assets/icons/`): the regular weight, at every size (they sit quietly beside the text; the person asked for gentler icons, 2026-12-12); filled only for Run and Stop. Never draw one by hand or mix in another family.
- Fonts: IBM Plex Sans for the interface, IBM Plex Mono for code and data (the releases' static files, whole: GPUI loads a variable font at its default weight only). Set on each window's root with `.ui()`. Text is drawn without Core Graphics font smoothing (`vendor/PATCHES.md`). Numbers that change in place use tabular figures.
- No layout shift: a state change never moves what is around it. Motion is rare: nothing animates continuously (idle CPU is budgeted).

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
- The binary budget is 50 MB (`scripts/baseline.sh`). Room under it is not an invitation: add bytes only for something people see or use.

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
  Admin: sessions and locks, roles and grants, vacuum and maintenance,
  server settings, replication. Never put an Admin action on a Work screen;
  link to it instead.

## The AI gateway (sequelizer-ai)

- All model access goes through `sequelizer_ai::Gateway`. Nothing else talks to a
  provider.
- Providers and models come from rig's catalog (`sequelizer_ai::providers()`,
  `sequelizer_ai::models(vendor)`). Do not hard-code provider or model lists.
- Keys come from `secrets` (Sequelizer's secrets file; the Keychain with the
  `keychain` feature) and are passed as `Credential::Key`. Never log, print,
  serialise or store a key anywhere else.
- Bedrock uses the AWS credential chain; we never handle AWS secrets.
- Never send table contents to a model unless the connection's AI privacy
  setting allows it (see the Settings boards).


## AI and the database

- How far the AI may go is `AiAccess`, set per connection by the person:
  suggest only, read, or draft writes. Production starts at suggest only, and
  raising it needs the database name typed.
- `AiAccess::verdict` decides what to offer. It is not the safety boundary:
  the driver enforces it in the database (a read-only session with
  `statement_timeout` and `lock_timeout`, a list of server-acting functions it
  refuses, and optionally the AI's own login). Never rely on parsing SQL alone.
- With the AI's own login, the AI connects only through `AiServer`, which
  checks the login on every connect and never falls back to the person's
  login. Creating or changing that login is an Admin action the person runs.
- The AI never runs schema changes or Admin operations, at any level.
- Writes always wait for a person's approval, each one. Every statement the AI
  runs, and every Admin action, goes to `sequelizer-store`'s audit log.
- Context for the model comes from `sequelizer-context`: catalog facts only. Data
  values (rows, `pg_stats` common values) only if the connection's AI privacy
  setting allows it.

## How to report back

- Paste the full output of any command that failed. Do not summarise compiler errors.
- List every ownership change (`T` to `&T`, a new clone, a new `Arc` or `Rc`) and why.
- List the commands you ran and whether each passed.
- Say what you did not do or could not check.