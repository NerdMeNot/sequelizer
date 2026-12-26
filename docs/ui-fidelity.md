# The app against the storyboard

Each screen that exists, compared with its board, rendered side by side.
A line is ticked when the app matches the board, or says why it differs.
Boards: the storyboard canvas, `project/*.dc.html`.

## Work window (Editor, V_EdEmpty, V_EdRunning, V_EdError, V_EdAc, V_EdMulti)

- [x] Type: SQL and data 12 px IBM Plex Mono, code line pitch 21 px, grid rows 28 px
      (comfortable; compact 22 later), body 13, section 15, screen title 22 (UXComponents).
- [x] Editor gutter: no tint and no rule; muted numbers right-aligned close to the text.
- [x] A new, empty tab says "A blank query on <connection>" with ways to start.
- [x] Toolbar: Run with its key, nothing explaining it; on the right, the
      connection's context ("prod-orders · srini_rw").
- [x] Results panel has a header: tabs (Result, History) on the left, the run's
      summary on the right ("20 rows · 2.84 s", "failed after 4 ms").
      No footer of internals (pages held, KiB).
- [x] SQL results have no row-number gutter (the table view has one).
- [x] Running: "Running · 12.4 s" counting, with Cancel ⌘. (not yet seen on screen: needs a slow statement)
- [x] Error: "ERROR: message (SQLSTATE) · line 4, column 26" in red, the server's
      HINT in mono, then what it means.
- [x] Completion menu: a muted kind letter, the name in mono, the detail on the
      right, a footer saying where the list came from and ⇥ to accept; the chosen
      row is a full-width tint. (not yet seen on screen: opening it needs a key press)
- [x] Tabs: an icon per kind, the active tab semibold on the work surface, close
      on hover only.
- [x] Rail: every item labelled, the list toggle labelled ⌘B. Each section brings its own list (SQL the explorer, Saved its list, Admin its pages), as the Nav board's PANEL_OF says. The assistant isn't a section: its switch is the title bar's Assist, at the right end, beside Go to object, since its dock opens on the right.
- [x] History is the rail's own list (changed 2026-12-12, at the person's ask; it was a tab of the results panel): this connection's runs from the history store, searchable, each its first line of code over when, how long and how it ended. Grouped under day headings on this Mac's clock (Today, Yesterday, the weekday within the week, then the date). A click shows the whole statement, highlighted, in a card over the editor, with Add to Query N (↵: appended after what is written, a blank line between, one undo), Open in new tab (⌘↵) and Copy; ↑ and ↓ in the card move to the next statement, and ↵ in the search shows the first match. A trash icon on the row under the pointer (and the picked one) deletes that statement from history at once, with no question asked (it is a convenience, and the audit log keeps its own record).
- [x] Several statements (V_EdMulti): ⌘⇧↵ runs every statement, or every one
      in the selection; ⌘↵ still runs the one at the cursor. Each gets a tab in
      the results header ("Result 1 · 5 rows", "Result 3 · 0 changed"), the
      header's right side sums the run up ("3 statements · 19 ms total"), and
      a whole run shows Result 1 when it ends. The first error stops the rest:
      "Statement 4 of 5 failed · 1 not run" in red, the failed tab shown, its
      error underlined in place, and the statements after it named but muted.
      Differs from the board: no Messages tab (the driver keeps no notices
      yet), and a result before the last keeps only its first page, since the
      connection holds one cursor; it says to run it alone to read further.
- [x] ⌘K (V_EdCmdk), also View › Commands…: the ⌘P box in a second mode.
      Commands with their keys (read from the keymap, the same list as
      Keyboard Shortcuts), the six most used when nothing is typed; statements
      run lately from history (searched as typing pauses, each once, opening
      in a new tab); a few matching objects; then "Ask the assistant", shown
      but not pickable until M7. Differs from the board, which shows ⌘K as the
      assistant editing the selected query: that is M7's, and lands here as
      the Ask line.
- [x] Transaction mode (V_EdTxn): no Begin button (removed 2026-12-12: people type BEGIN, COMMIT and ROLLBACK); once one is open, an
      amber pill "In a transaction · 3 statements · 4 min" with Commit and
      Roll back. Idle five minutes, its words turn red: "idle 6 min, holding
      its locks". A failed one is red, "Transaction failed: roll back to go
      on", with Roll back only. The state is the driver's, read after every
      statement (no round trip); the session is the window's, so every tab
      shows it. Closing the window (button, ⌘⇧W or its last tab) with one
      open asks first; closing another tab doesn't end it, so doesn't ask.
      Differs from the board: its age is written to the minute and redrawn
      once a minute (nothing ticks by the second), and "holds row locks on
      orders" is not named (that needs a pg_locks read; Admin's).

## Explorer (Nav, ExplorerStates, ExplorerRules, ExplorerPanels, UXExplorer)

- [x] The list beside the rail is the explorer: database ▾ / schema ▾ scope,
      a filter, kind tabs with counts (Tables, Views, Functions, More ▾ with
      the rest), PINNED, then every object of the kind in the schema, with a
      log-scale size bar and the catalog's row estimate (~4.0M, ~900k, 0).
- [x] One catalog round trip on connect (four pipelined queries); filtering,
      counting and switching kind or schema are local. Extension members are
      left out.
- [x] The five situations: normal; filtering (matches here, then elsewhere
      with their kind); no match (says what was searched, offers the closest
      name in any schema); empty schema (owner, and whether this login can
      CREATE there); 2,140 tables (only the rows in view are drawn).
- [x] ▲ on a table with over 20% dead rows and over 1 GB, or past
      autovacuum_freeze_max_age; its tooltip points to Admin › Maintenance.
- [x] Click opens: a table, view or sequence's rows, a function's definition,
      in one preview tab (italic title) that the next click reuses;
      double-click or ⌘-click keeps a tab. The statement it ran is in the
      editor.
- [x] Insert and Peek on the row while hovered; Space peeks (columns, types,
      size, comment; catalog only). ↑ ↓ ↵ and Esc work in the list and its
      filter. A view's, materialized view's or foreign table's columns are
      read when it is peeked (one query), since the completion catalog has
      tables only.
- [x] Drag a name into the editor: it goes in where it is dropped, quoted
      only when it must be.
- [x] More lists the schema's other kinds, then "In database …" (event
      triggers, with the event each fires on), then names the Admin kinds
      and says they belong there. A kind chosen under More lights More; the
      caption over the list names it.

Differences, the app over the boards:
- The list is in the SQL section; there is no separate Explore section on
  the rail yet, nor Saved, Boards, Optimise or Admin.
- ⌘P "everything" search is not built; the filter's caption says
  "Elsewhere in this database" instead.
- Right-click pins or unpins (the boards' full menu: copy name, generate
  SQL, export, ask about it, comes later).
- A click opens the data (or definition) as a statement in a query tab, not
  the table tab with sub-tabs: that is M3. Types and aggregates open nothing
  yet; their peek says so.
- Switching database reconnects a saved connection with its Keychain
  password. Every work window is a saved connection's (only the
  `SEQUELIZER_DEV_PG` switch opens an unsaved one), so asking for the
  password again when an unsaved one switches has no way to be reached
  yet; it is to be built with the first path that opens one.
- Editing in the preview tab keeps it, as a double-click would.
- Event triggers open nothing yet (their definition is M3).

## Connections (Connections, V_ConnEmpty, V_ConnDark, V_ConnLost, Welcome, V_First*)

- [x] Connections is its own window (one at a time; ⌘⇧O brings it back): a
      filter, connections grouped Production, Staging, Development, Local,
      each with its host, engine and version, and "open" or when it was last
      used; a detail pane (Connection, Safety, Pick up where you left off)
      with Edit, Duplicate and Open window.
- [x] Each connection opens its own work window; opening one that is open
      brings its window forward. The app quits when the last window closes.
- [x] No connections yet: "Connect to your first database" with New
      connection and Paste a URL.
- [x] First run shows Welcome once (remembered in the store's settings).
- [x] The macOS menu bar: Sequelizer, File, Edit, View, Query, Window, Help
      (Keyboard Shortcuts, a window listing every binding as the keymap has
      it, and macOS's menu search).
- [x] Pick up where you left off: a recent statement opens the window with
      it in a new tab.
- [x] A work window whose connection failed offers Reconnect.
- [x] No connections yet also offers "Start a local one" (the Docker
      command, to copy) and "Found on this Mac": PostgreSQL answering on
      127.0.0.1:5432–5439 or the sockets in /tmp, asked when the screen
      shows and on Look again, never on a timer. Use it opens the new
      connection screen with that address typed in.

Differences, the app over the boards:
- "Start a local one" gives the Docker command to copy; Sequelizer runs
  nothing (decided 2026-12-09).
- "Found on this Mac" finds running servers, not the board's ~/.pgpass,
  pg_service.conf and DATABASE_URL entries (decided 2026-12-09: local
  servers only).
- Welcome is its first page only. The board's pager goes on to theme,
  assistant and "what it may send": those pages come with the assistant
  settings (M7) and following macOS's appearance (M8), and the dots with
  them.
- Safety shows the environment and what the assistant may do; the boards'
  Writes and Timeout rows wait for per-connection safety settings (M7).

## New connection and Test (NewConn, ConnTest, V_Test*)

- [x] Test is a list of the checks it made, in order, each with its time
      (DNS, SSH tunnel, TCP, TLS, sign in, version, privileges, extensions,
      clock), stopping at the one that failed, saying what was tried and why
      beside it; "Ready to save" with Save and open; "What this login can see".
- [x] An SSH bastion whose key is unknown shows its SHA-256 fingerprint and
      "Trust this key and retry"; trusted keys are kept per host and port.
- [x] Reach by Host & port, URL or SSH tunnel (ssh-agent, or a key file
      with its passphrase, if it has one, kept in the Keychain under
      `connection-<id>-ssh-key` once the bastion accepted it).

Differences, the app over the boards:
- NewConn's Safety and Assistant cards wait for M7; the form keeps "Test
  before saving" on the right.
- Over TLS, signing in binds the channel (SCRAM-SHA-256-PLUS with the
  certificate's hash) whenever the server offers it; a certificate signed
  with SHA-512, RSA-PSS or Ed25519 signs in with plain SCRAM.
- Key files locked with a passphrase are read with russh's `key-encryption`
  (approved 2026-12-09): OpenSSH, PEM and PKCS#8 files. A PKCS#8 file locked
  with SHA-1 (what macOS's LibreSSL `ssh-keygen -m PKCS8` writes) can't be
  read; the message says to rewrite it with `ssh-keygen -p`. SSH host
  certificates are out (decided 2026-12-09).

## Table view (TableView, V_TvIndexes, V_TvRelations, V_TvTriggers, V_TvPolicies, V_TvGrants, ObjectDDL, V_TvDark)

- [x] Clicking a table opens its tab (preview, italic title, the table's
      mark): where it is ("connection · database · schema"), its name in
      mono, "rows (estimate) · heap · indexes · TOAST", then sub-tabs with
      counts. Everything but Data is one catalog read (eleven queries, one
      round trip); switching sub-tabs reads nothing. Refresh reads again,
      Data from the top.
- [x] Data: the table's rows read by its key (`WHERE key > last ORDER BY
      key LIMIT 256`): nothing held open on the server between pages, never
      released, a far jump skips only from the nearest page read. Rows are
      numbered in a gutter sized for the table's estimate (no shift while
      scrolling). A table with no usable key (no primary key, no plain
      unique index on NOT NULL columns) is read through the cursor, with a
      footnote saying why. Inside the person's own transaction a page read
      goes in a savepoint, so a failed read never aborts their work.
- [x] Structure: #, column, type, null, default (identity and generated
      said in words), null %, distinct ("unique", "unique-ish", a count),
      comment or "FK table.column"; constraints below (NOT NULL left to the
      Null column). Each card's footnote says where its figures come from.
- [x] Indexes: name, definition (· unique, · primary key, · invalid), size,
      scans (0 in warning), last used ("never" in warning) where the server
      records it (`Capabilities::index_last_used`, PG 16+); the column is
      hidden otherwise and the footnote says so. Below, a callout for each
      plain index never scanned that backs no constraint, with what dropping
      it frees and Draft DROP (`DROP INDEX CONCURRENTLY …` in a new SQL tab,
      for the person to run).
- [x] Relations: what the table points to, left; what points to it, right;
      each with its columns and whether the referencing side is indexed.
- [x] Triggers: name, when, function, state (disabled in warning).
- [x] Policies: the board's "Row-level security is off" card; RLS on with
      no policies says only the owner sees rows; policies otherwise.
- [x] Grants: role (owner marked), a tick per privilege, the logins that
      get it through membership.
- [x] Info & DDL: the facts strip (type, live rows, dead rows %, sizes,
      owner, tablespace, last vacuum and analyze with "auto ·", row
      security, counters reset) and comment; Constraints / Indexes /
      Triggers / Comments / Owner & grants / IF NOT EXISTS boxes; sections
      with counts ("off", "none") that jump to their line; the script in a
      read-only editor (select, copy; never edited), Copy, Open in SQL tab.
      A section puts its first line at the top. Under the script, Depends
      on / Used by (closable): types, functions, sequences and tables the
      table's parts use, and the views, functions and other tables' parts
      that use it, each with the part it goes through.
- [x] Moving the window to another database re-reads open tables there;
      results from the old one stay shown, say why they read no further,
      and let go of the old connection so it closes.
- [x] Light and dark; loading, missing (dropped since listed) and failed
      (with Try again) states.

Differences, the app over the boards:
- Profile has a section of its own below; "Edit structure" for M4; the callout's "Test in
  what-if" and its "~4 % of UPDATE cost" for Optimise; "Draft a policy" for
  M7; Compare with staging (and its Diff tab) and Change history for a later
  release; the inferred (dashed) relation needs AI Memory (Release 2).
- Relations are cards in two columns, not a drawn diagram with arrows
  between boxes.
- The info strip has no CREATED: PostgreSQL records no creation time. It
  says when the scan counters were reset instead.
- An index callout is one card per unused index, not one sentence for the
  worst.
- The tab keeps a (hidden) query editor and grid: a table tab is a query
  tab showing the table view, so Data, history and the one-cursor rule are
  shared with query tabs.

## Other kinds (ObjectKinds, V_OkView, V_OkMatview, V_OkFunction, V_OkSequence, V_OkEnum)

One screen for views, materialized views, functions (and aggregates), sequences and types: the definition, source or values on the left; facts, a callout when one applies, and actions on the right. One catalog round trip when the tab opens and on Refresh. Every action drafts SQL into a new tab; the screen never writes.

- [x] View: definition (`pg_get_viewdef`), Reads, Used by, security_invoker, Columns; the exposure callout names the role and table (`aclexplode` + `has_table_privilege`); Open as data, Edit as CREATE OR REPLACE, Draft security_invoker.
- [x] PostgreSQL 14 has no security_invoker: the fact says the view runs as its owner, the callout says to grant the view only to roles meant to see everything in it, and no draft is offered (`Capabilities::view_security_invoker`).
- [x] Materialized view: rows, size, populated; whether CONCURRENTLY is possible (a unique index), refresh cost from the tables it reads and their sizes, Read by. Refresh concurrently only when populated and indexed.
- [x] Function: signature as the headline; language, volatility, SECURITY DEFINER and return type underneath; source; Owner (superuser), Executable by, search_path, Calls (`pg_stat_user_functions`, or "not counted" when `track_functions` is off). A definer function with no search_path gets the callout and Draft the fix (SET search_path, REVOKE from PUBLIC when PUBLIC can run it).
- [x] Sequences: every sequence in the schema, ranked by how much of its range is used (the column type's limit when it is narrower than the sequence's); the closest gets facts, a callout at 50 % or more, and Draft a bigint migration for integer and smallint.
- [x] Type: enum values, a domain's base and rules, composite attributes, a range's subtype; Used by (also through the type's array); Similar data (text columns whose common values match an enum's, from `pg_stats`); "Made, then never used" for an unused enum; See <column> opens that table; Drop the type when nothing uses it.
- [x] Reading, missing (dropped or renamed since the list was read) and failed (with Try again) states.
- [x] Light and dark checked by screenshot.
- Differences from the boards:
  - The clicked sequence isn't marked in the table: the table is ranked by headroom, and the headline says how many there are.
  - Last refreshed (materialized view) and growth per day (sequence) need Sequelizer's own stat snapshots (Overview, M6). Until then the callout says PostgreSQL doesn't record refresh times.
  - The view board's "Who can read it" button waits for grants on views. The exposure callout names the readers instead.
  - Compare with staging, Diff, Change history and Test in what-if come with their milestones.
  - Extensions have no screen here: installing one is an Admin action, and the explorer leaves them out until the Admin surface exists.

## ⌘P, go to anything (UXAnatomy, UXComponents, UXExplorer, ExplorerStates)

- [x] ⌘P (also View › Go to Object…, and the Keyboard Shortcuts window) opens one box over the window that searches every schema, not just the explorer's.
- [x] Objects and columns are matched locally as you type, from the explorer's listing and the editor's catalog, with no round trip. The ranking: the name itself, then names that start with it, then a word inside the name, then anywhere in it, then its letters in order.
- [x] Grouped by kind, the group with the best match first; six per kind, then "and N more". Columns are listed as schema.table.column with their type, and open their table.
- [x] The schema is a faded prefix, and what matched is picked out in the accent colour.
- [x] `schema.name` narrows by schema; `table.column` narrows columns by table.
- [x] View definitions: once typing pauses (250 ms, three characters or more), one query of at most 20 views. It searches each view's stored query, never printing it, so a view dropped meanwhile can't fail the search.
- [x] With nothing typed: Pinned, then objects opened lately in this window.
- [x] Nothing found: says so, and offers the closest name.
- [x] ↑ ↓ move, ↵ opens in the preview tab, ⌘↵ opens beside, esc or a click outside closes.
- [x] Light and dark checked by screenshot.
- Differences from the boards:
  - Saved SQL is searched by name only, after the objects, at most five.
  - Recent objects last only as long as the window. Restoring tabs and windows across restarts is planned separately.
  - The title bar has no ⌘P hint yet; the menu and the shortcuts window show it.
  - "Views that mention" also matches a column of a table the view reads, even when the view doesn't use that column: the stored query lists every column of each table it reads.
- Since M3e: the title bar has "Go to object ⌘P" (shown once connected); recent objects are kept in Sequelizer's own file per connection and database (names only, the last 8); the sequence you clicked is drawn in the accent colour in the sequences table.

## A table's Data: filters, keys and JSON (V_GridFilter, V_GridFk, V_GridJson)

- [x] The filter bar over Data: chips for the filters applied, "+ Filter", and the server's estimate for the filtered rows with how long the plan took. It shows for a table read by its key.
- [x] The editor: a column and a test (offered by the column's type, likeliest first: "in the last" for times, "contains" for text and JSON), a value, the exact `WHERE` clause, and what the plan says: the index it uses, or a warning that it reads the whole table when that table is big. Plans are asked for only once the filter is whole, 300 ms after typing pauses.
- [x] The column's commonest values from `pg_stats`, with their shares, to click instead of typing; for "is one of", several.
- [x] Every page, the count and the plan go through the filters. The filters are typed literals (`E'…'::type`), never spliced text.
- [x] A chip opens its filter to change; its cross removes it.
- [x] Space on a cell (or a click on a foreign key) peeks at it. JSON is laid out a member a line; clicking a line copies its path as SQL (`meta->'device'->>'os'`) or filters by its value (`meta #>> '{device,os}' = 'iOS'`). Other values show whole; one the page cut is read again by its row's key.
- [x] Foreign-key columns are drawn as links. The peek shows the row the key points to (or says that no row has the value), "Open in <table>" opens that table on the row, and "All rows with this <column>" filters here.
- [x] A login that may read only some columns (column-level SELECT, read with the table's details through `has_column_privilege`) is told which before anything is read: "You can see 4 of 10 columns of shop.orders". "Show the 4 columns" reads just those by key, says under the grid how many are hidden, and filters offer only those. When the key itself is hidden, the button opens the readable columns as a statement instead. "Who can see the rest?" opens Grants.
- [x] No rows: "No rows match these filters". When a filter asks for a value that isn't among the values `pg_stats` lists for the column, it says so, and offers the listed value most like it ("Use status = cancelled"); "Clear filters" removes them all. With no filters: "No rows in <table>". Once a read comes back whole, the bar says how many rows exactly instead of the estimate.
- [x] Loading: a table read again (its filters changed) keeps its rows on screen, dimmed, with "Loading… 1.4 s · Cancel esc" over them. Esc or ⌘. cancels on the server; the rows from before stay, and the status bar says so.
- [x] Light and dark checked by screenshot.
- Differences from the boards:
  - The empty state never says a value is one the table "has never had": `pg_stats` is a sample, so it says the value isn't among those listed, and only claims every row was covered when the listed shares add up to all of them. "Did you mean" is offered only for a close spelling, not a guess at meaning (the board's on_hold → pending).
  - The loading note sits over the grid's top-right corner, not in the filter bar.
  - The board's denied state shows its filter chip and Copy as / Export / + Row above the callout; here the bar appears once the columns are shown.
  - One filter is edited at a time, in its own popover, rather than all of them in one.
  - The near-duplicate hint ("canceled: 2 rows") isn't built.
  - "Copy as", "Export" and "+ Row" on the bar come with editing and export, later in M4.
  - The foreign-key peek doesn't count the rows that point to the same row: that would cost a count per click.
  - "Open in customers", not "Open customer": a table's name doesn't say what one row of it is called.
  - The explorer keeps its highlight on the table clicked when a peek opens another table.

## Editing a table's rows (V_GridEdit, V_GridCommit)

- [x] Enter or a double-click types a new value into a cell; Enter keeps it, Esc drops it, clicking away keeps it. ⌫ makes the selected cells NULL; ⌘⌫ marks the selected rows to be deleted (again: kept).
- [x] A cell with a new value is tinted amber with its new value in the warning ink; a row to be deleted is tinted red and struck through. Nothing is sent until committed.
- [x] The status bar says "N edits pending" with Review & commit… and Discard; ⌘S opens the review too.
- [x] The review shows the exact statements (`BEGIN; UPDATE … WHERE id = 48117703 AND status = 'pending'; -- only if nobody changed it … COMMIT;`), the rows they touch, and the triggers they set off (from the catalog, enabled ones whose events and columns match).
- [x] On production the connection's name is typed to confirm; Commit stays off until it matches.
- [x] A refusal is rolled back whole and said in the person's terms: the login's privilege (with Grants), a row-level security policy (with Policies), a row someone changed since it was read (Discard and read again), an open transaction in a query tab, or the server's own words (a constraint).
- [x] A cell that can't take a new value says why under it: the login may read but not change the column, a generated or identity column, NOT NULL, a value too long to edit in the grid, a table without a key.
- [x] Light and dark checked by screenshot.
- Differences from the boards:
  - The dialog dims the table's area, not the whole window.
  - The board's "Its payment is captured… Ask the assistant" is the assistant's (M7); not here yet.
  - A refused statement isn't highlighted in the script; the refusal names it ("Statement 2 of 3").

## Copy as, export, new rows, the grid's menu (V_Export, V_GridEdit's bar)

- [x] Data's bar ends with Copy as ▾, Export and + Row (+ Row only when the login may insert).
- [x] Copy as: CSV (RFC 4180, NULL empty, an empty string `""`), TSV, JSON lines (numbers, booleans and JSON as themselves), a Markdown table, or one SQL INSERT. It copies the selection, or every row read when nothing is selected.
- [x] Right-click on a cell: Copy, Copy with column names, Copy as …, Set to NULL, Delete rows. A right-click outside the selection selects that cell first.
- [x] A click on a column's header selects that column's rows; shift-click spans columns.
- [x] Export: every row the filters let through, with the estimate; CSV, TSV, JSON lines, Markdown, SQL INSERTs; the save panel; progress; Stop; Show in Finder.
- [x] Personal data: a column whose comment holds `[pii]` asks for a reason before export, and the export and the reason go to the audit log.
- [x] + Row: one field a column, each saying what empty means (default, NULL, required). The row waits with the other edits and is added on commit.
- [x] Light and dark checked by screenshot.
- Differences from the boards:
  - Export reads by key, 2,000 rows at a time, through the same keyset read as Data, not `COPY … TO STDOUT`. Values are written whole. COPY would need a direct `futures` dependency to read its stream, and this is fast enough for a person's export.
  - The board offers "only the 20 rows on screen" and "the whole table" as well. Copy as covers the rows on screen. Without filters, Export is the whole table.
  - Excel and Parquet aren't offered: each needs a new dependency for a binary format.
  - Columns marked personal in Memory (★ facts) come with Memory (Release 2); for now only the `[pii]` comment marks them.
  - A new row isn't drawn in the grid before commit; the status bar counts it, and the review shows its INSERT.

## Import (ImportExport, V_ImpErrors, V_ImportDark)

- [x] Import on Data's bar (when the login may insert) opens a file: UTF-8 delimited text (comma, semicolon, tab or bar), header row found, quoted fields with line breaks, a BOM dropped. A file that can't be read says why in the dialog.
- [x] Map columns: each file column with a sample, its guessed type and where it goes (matched by name, or by a likely name such as `starts` → `starts_on`; any can be changed or skipped), and a check (matches, renamed, values in another date format, or values that may not fit the column's type).
- [x] Into: the existing table (a record whose key is already there updates that row, `ON CONFLICT … DO UPDATE`), or a new table made from the guessed types (each can be changed).
- [x] Check all N rows: every record is tried on the server inside a transaction that is rolled back. It shows will insert / will update / rejected, and each rejected line with its column, value and what PostgreSQL said (SQLSTATE included). Past 200, the rest are counted by kind.
- [x] Import N rows commits the good rows and leaves the rejected out. "Save rejected rows…" writes those records as they were in the file, with its header. On production the connection's name is typed to import.
- [x] Values are never cut to fit: a value too long or a number too large is rejected, as an INSERT would reject it.
- [x] Light and dark checked by screenshot.
- Differences from the boards:
  - Records stream into the temporary table by one `COPY FROM STDIN` (batches of 500 records or 1 MB), about five times faster than the batched INSERTs it replaced (4M rows: 2.5 s against 12–18 s on the server). `futures-sink` is a direct dependency for this alone. Records are then tried 2,000 at a time, each chunk as one INSERT; only a chunk with a bad row is tried again row by row (a subtransaction each), which is what lets every bad row be named.
  - The file is never held in memory: it is read in 64 KB pieces to learn its columns (types are guessed from every value, not a sample), and again by the connection as the server takes it, at most two batches ahead. A 230 MB, 4-million-row file checks with the app at 111 MB peak (it idles at about 99 MB); the previous version reached 1.4 GB on the same file. Reading, sending and trying each show progress, and Cancel stops a check or import part way (rolled back). Once every row is sent the line says the server is getting them ready, rather than sitting on "all sent". That 4M-row file now checks end to end in about 25 s.
  - An app that quits or crashes mid-import doesn't leave the server working: the import's transaction sets `client_connection_check_interval` to 1 s (PG 14+, ignored where the server's platform can't check), so the server ends the statement, and lets go of its locks, within a second or two.
  - Encodings other than UTF-8 aren't converted; the dialog says which line isn't UTF-8. There is no size limit; a record over 16 MB, one with more than 1,600 fields, or a NUL byte says the file isn't delimited text.
  - For a value too long or out of range, and for foreign keys and checks, the server doesn't name a column, so the Column cell is blank there (the message says which).
  - Empty fields are NULL; there is no setting for an empty string.

## Memory with large values (export and the grid)

- [x] Export asks for rows by size, not a fixed count: the first part is 50 rows, then about 4 MB worth (at most 10,000 rows, growing at most four times a part). Writing a part overlaps reading the next, so at most two parts are held. A 1 GB table of 400 KB documents exports with the app at 161 MB peak (the previous version: 1.8 GB), byte for byte the same as PostgreSQL's own CSV.
- [x] The grid cuts each value on the server (`left(format('%s', value), 4097)`, so every type reads as its output writes it) except the key's, which the next page is read after. Opening that table costs 113 MB (previously 311 MB; rows of 5 MB would have cost several GB).


## Scroll bars on the rows

- The boards draw no scroll bar on the grid. In use, without one there is no telling how long a table is, so the app wins: a thin thumb on the right (and along the bottom when the columns are wider than the panel), in `strong`, over the cells, with no track and no animation.
- The thumb's length is the share of the rows in view; its place is how far down the view is. Until the rows are counted, a table read by key uses the catalog's estimate (the same number as the gutter), so the thumb is right from the first page and can be dragged anywhere; a statement's result uses what has been read plus a page, as before.
- Pressing the track moves the thumb's middle there; dragging follows the pointer anywhere in the window until the button comes up. If the estimate was high, the empty page past the end bounds the rows without guessing their count; the page that holds the end then counts them.

## Explain (Plan, V_PlanEmpty, V_PlanGeneric, V_PlanCompare)

- [x] ⌘E plans the statement at the cursor (or the selection); ⌘⇧E runs it for actual times. Both are in the Query menu, ⌘K and the Keyboard Shortcuts window. The plan shows in a Plan tab of the results panel, beside Result and History.
- [x] Facts over the steps: time (or the planner's cost when nothing ran), the hot step's share, rows read against rows kept, and pages in memory and read. Then a row per step: what it does and on what, its conditions, its own time (or cost) with a bar for its share, and its rows. The worst step is tinted when it takes more than half. A step whose estimate was off by more than ten times shows the estimate under its rows.
- [x] A run happens only when asked: inside a transaction (in the person's own transaction, a savepoint) that is rolled back. A statement that changes rows is planned first and asks before it runs ("Run and Roll Back"). In the person's transaction, even a statement that fails to plan leaves the transaction as it was. Text holding two statements is refused before anything runs.
- [x] A statement with `$1` gets `EXPLAIN (GENERIC_PLAN)` on PostgreSQL 16+ (the `generic_plan` capability). On 14 and 15 it says to put values in their place.
- [x] Compare: once a second plan comes back, "Compare with before" shows both side by side, with the time (or cost) now against before and the factor. A run of the same statement replaces its own estimate instead of becoming "before".
- [x] Light and dark checked by screenshot (PG 17: estimate, run, compare, the write's confirmation).
- Differences from the boards:
  - The board's Optimise screen (a "Plans" page with the week's costliest queries, HypoPG what-ifs, time measured on staging) is the Optimise release; this is the per-statement plan from the editor. The empty state says how to ask for a plan instead of listing statements.
  - Pages are counted, not turned into bytes: the page size is the engine's, and the plan doesn't carry it.
  - Steps under a parallel gather share their loops between the workers and the leader: their time counts once, their rows over every loop.
  - Asking for a plan closes the connection's open result, as running another statement does; its rows stay, marked released.

## Far jumps on the rows

- [x] A page far from any held (a drag of the scroll thumb, a click on the track) is fetched only once the rows in view have stayed put for 120 ms; scrolling page by page fetches at once, as before. Until then the rows show as not yet read.
- [x] Measured with the grid bench (1M rows × 50 columns, server cursor, 300 frames of random jumps among 900): 58 fetches before, 7 after; pages held 24 (16 MB, the whole cache) before, 8 (5 MB) after; peak memory 124 MB before, 112 MB after; layout p95 1.7 ms before, 1.5 ms after.

## Saved SQL (the Saved rail section)

- [x] ⌘S saves a query tab's SQL under a name, per connection and database, in Sequelizer's own file on this Mac. A tab saved once saves again under its name without asking; ⌘⇧S always asks.
- [x] The naming box suggests the tab's title, and says when ↵ would replace something saved under that name.
- [x] The Saved section lists them newest first: name, how long ago, and the first line in mono. A click opens it in a new tab, or shows the tab that already holds it; × on hover forgets it once confirmed (a tab holding it keeps its text, and its next ⌘S asks for a name).
- [x] ⌘P finds them by name; ⌘K has Save, Save As and Show saved SQL; File › Save and Save As…; View › Saved SQL.
- [x] Empty, reading, no connection and "saving is off" (the file couldn't be opened) each say so.
- [x] A save that fails says so in an alert, with the reason, and that the SQL is still in its tab. Checked by screenshot, as is the Forget confirmation.
- [x] Light and dark checked by screenshot; clicking a row, × with Cancel and with Forget, and the naming box are driven by clicks and keys in GPUI's test window.
- Differences from the boards:
  - No folders or tags yet, and no sharing: it is a flat list per database. Folders come with the Questions library (5b).
  - Forgetting asks first; there is no undo.

## Database overview (2a Overview, its dark, empty and limited variants)

- [x] Opens as a tab of its own: the database menu in the scope bar (its first item), View › Database Overview, and ⌘K. One per window; asked again, it shows that tab. A switch to another database reads it again there.
- [x] Header: where it is, the database's name, "PostgreSQL 17.10 · 139 MB · 7 tables in 3 schemas", and Refresh.
- [x] Five figures, each with where it comes from: Size (with growth a day), Busy (statement time over wall time from pg_stat_statements), Sessions (with idle in transaction), Cache hit (with shared buffers), Replica lag.
- [x] Where the space is: a bar by schema (four named, the rest "other") with sizes and shares, then the largest tables (rows, size with a bar to scale, rows inserted a day). A click opens the table. A table under an exclusive lock (a migration's ALTER) shows the catalog's estimate, marked ~, instead of waiting for the lock.
- [x] Needs attention: blocking sessions, wraparound (with days left once there's a rate), one statement taking much of the time, dead rows, unused indexes (only after a week of statistics), replica lag. Most urgent first, each with its source. Dead rows and wraparound open their table; the heavy statement opens in a query tab; a blocking session opens nothing (ending it is Admin). "Nothing needs attention." when so.
- [x] A login without pg_monitor (pg_read_all_stats) is told what it can't see and given the GRANT, as the limited board does.
- [x] What changed recently: each catalog read is compared with the one cached on this Mac; tables added or dropped and columns added, dropped or retyped are kept (the newest 200) and the latest six shown.
- [x] Growth comes from readings kept on this Mac, at most hourly, for five weeks, measured against the earliest of the last eight days. Until an hour has passed the figure says so.
- [x] Empty database: "This database has no tables yet", with New table… drafting a CREATE TABLE in a query tab.
- [x] Two round trips (catalog and activity together, then pg_stat_statements), no table rows. Inside the person's transaction it goes in a savepoint.
- [x] Light, dark, limited (sqz_ro), empty and with changes checked by screenshot (PG 17); the largest-table and signal clicks are driven in GPUI's test window. Server tests on 14 to 18, including the lock.
- Differences from the boards:
  - Busy is sessions at work on average, not "of 32 cores": PostgreSQL doesn't say how many cores it has.
  - No "updated 14:02 · every 10 min" and no "Checked 14:02": nothing refreshes on a timer (idle CPU is budgeted), and Refresh reads it again.
  - The empty board's Run a .sql file, Import a CSV and Restore from staging wait for their features; New table drafts SQL rather than opening a designer.
  - Deploy markers in What changed recently wait for a way to add them.
  - Signals link to the table or statement concerned, not to Activity, Health or Advisor screens, which come with Admin and Optimise.

## A table's Profile (2b Profile)

- [x] A sub-tab between Data and Structure. The statistics are read the first time it shows (one query on pg_stats), and again on Refresh.
- [x] Four facts: rows (estimate, when analysed), on disk (table · indexes · TOAST), dead rows (when vacuumed), row width.
- [x] Up to four charts, for the columns where one says something: the commonest values as bars when they cover most rows (with the share of other values and of NULL), otherwise a histogram of numbers or times (median under it, a long tail cut off and said). Keys get none.
- [x] Every column: type, NULL share ("never"), distinct values ("unique", a count, or a share of rows), width, commonest values.
- [x] The footnote says it's all pg_stats from the last ANALYZE, no rows read, and how many columns are left out (never analysed or not readable by this login). A table never analysed says so; ANALYZE is Admin, so it isn't offered.
- [x] Light and dark checked by screenshot (PG 17); asking once and not again is driven in GPUI's test window. Server tests on 14 to 18, including a login allowed one column.
- Differences from the boards:
  - No "Count exactly" button here: Data has one ("Count rows", over the rows).
  - No hour-of-day heatmap: pg_stats keeps a histogram of the values, not of their hours, so the time histogram shows the spread instead.
  - Growth a day for one table isn't on Profile; the Overview's largest tables have it.

## Settings › AI (M7a)

- [x] Settings opens with ⌘, (and Sequelizer › Settings…), one window; a second ⌘, brings it forward on the page asked for.
- [x] Not set up: the two ways in, what was found on this Mac (a running Ollama, provider keys in the app's environment), and what stays off. Looking for Ollama is one local request when the window opens, two seconds at most; nothing else touches the network until Check is pressed.
- [x] Add a provider: every provider in rig's catalog, grouped (Popular, On this Mac, Your company cloud, More), with a filter. The form takes a key (secret field, mono) and an optional address, and Check and add sends one request ("Reply with OK", 16 tokens at most, its price shown before) and shows the provider's own words when it fails, with what to do. Nothing is kept until it passes.
- [x] A provider kept: where its key is, the last check (model, reply, time, cost), its address, the environment, and its models from the catalog (or those pulled into Ollama), with older ones hidden until asked and the jobs each is used for. Replace checks a new key before saving it; Remove forgets the provider, its key and every job that used it.
- [x] Models for each job: Answers and ⌘K, Database review, Table memory. A new provider fills only jobs without a model: a careful model for the first two and the cheapest for memory, from the catalog's prices; on this Mac, the model that answered the check. The picker lists every current model of every provider kept; one that can't call tools is shown but can't be picked for a job that needs them.
- [x] Spend: every request's tokens and list-price cost are kept on this Mac (the check counts); the month's total and each job's are shown, against a limit if one is set.
- [x] Light and dark checked by screenshot: empty, add form, a failed check (llama.cpp's address answered by another server), Ollama kept and its page, the overview, the picker. The check itself was run against a stand-in for Ollama on 127.0.0.1:11434; no cloud provider was called.
- Differences from the boards:
  - No key fragment ("sk-ant-…4f2a"): Sequelizer's own file never holds any part of a key, so the page says where the key is instead.
  - The sidebar had only AI in M7a; M7b adds AI access and AI privacy. Other sections come with their milestones.
  - No separate Bedrock or local-model pages: Bedrock waits for its feature build, and a local server's state and models are on its provider page.
  - The month runs from the 1st in UTC, not local time.
  - llama.cpp's server is checked as model `default`: it serves the one model it was started with, under any name.

## AI access, AI privacy and the AI's own login (M7b)

- Access and privacy live in their own table per saved connection, defaulting by environment, so the connection form is unchanged. Every change goes to the audit log, with the person's login and the old and new level.
- Raising production (to Read or Draft writes, or turning on rows) opens the board's confirmation card in place of the page; the field must match the database name exactly. Lowering never asks.
- Privacy: the board's "Schema & stats" column is "Schema: always". The rows setting covers both rows and `pg_stats` common values, since both are data; one switch, not two.
- Personal columns are the ones commented `[pii]` in the database until Table Memory (M8) can mark them.
- "Runs as" shows the person's login and "read-only" when there is no AI login; with one, its role and whether it passed its last check.
- The AI login page connects only when opened, and closes the connection when you leave.
- "Copy for your DBA" copies the SCRAM verifier, never the password, wrapped in `BEGIN` and an advisory lock: the DBA's run then gives the login the password this Mac keeps, and two runs at once can't race. The board copied plain SQL with a placeholder password.
- The board's password field is gone: the app makes 64 random characters and keeps them in the Keychain; the shown SQL and the audit log carry `'…'`.

## The assistant (M7c)

- (Gone since 2026-12-27: Converse is the only place for a conversation, and ⌘I opens it. What follows is how the dock was.)
- It is a dock on the right of the work window, 380 px, opened by ⌘I, the title bar's Assist (lit while open), or ⌘K's "Ask the assistant" row (which asks what was typed). ⌘K stays the command palette, so the board's inline ⌘K edit is ⇧⌘I (and the toolbar's Edit).
- "Looking at" is the active tab: its SQL (the first 4,000 characters, struck through and marked "not sent" where the connection doesn't send query text), the last error, or the table or screen it shows. Each item can be taken out of a question.
- It knows where the person is: the tray carries the table, SQL or error, and in Admin a Screen line, the page and what its last read counted (connections, chains of waits, jobs suggested, settings worth a look, areas this login lacks), counts and names only. It refreshes when the page changes or a read lands.
- It sends the person elsewhere when the question belongs there: the brief lists Sequelizer's screens (a query tab, the overview, Saved, a table, Admin's pages where the connection has Admin), and an answer links to one as `[Open …](sequelizer:<id>)`. The link is drawn as a button in the app's own words ("Open Sessions and locks"); the person presses it or not. A table must be in the catalog; any other link stays words. It never acts on the page it opens.
- Under the starters, the five newest earlier conversations on this database, and All (the rail's Chats): + starts a new one without losing them.
- The rail's Chats lists every conversation on this connection and database, newest first, grouped by day like History, with a search over their first questions. A click reopens one in the assistant (opening it if hidden), the one shown is marked, and the trash icon forgets one (a shown one is left for a new conversation). It reads again when a turn is kept.
- Starters follow the tray: an error, a table, SQL, the database, or Admin's page (Sessions: "Is anything blocked right now?", and so on). "Explain this error" is also a button on the error itself, which asks the assistant.
- The trace shows each catalog look and each statement the AI ran, with its outcome; notes from the database's memory that went with the question show first, as "memory", and the source line says "From memory, …". With a table on screen, the empty panel shows the newest note about it ("Noticed from memory"). Writing notes is Table Memory's (M8). The link to a History panel is not built.
- SQL in an answer is a draft: Open in editor puts it in a new tab, Copy copies it; the assistant never runs it. At draft-writes, an INSERT, UPDATE, DELETE or MERGE is drawn as the approval card instead (see below).
- The footer says who reads run as ("your login" or the AI's own login), the model, and the limits ("Read-only · 30 s · 50 rows"), or why it only writes SQL (suggest only, or no rows sent).
- Reads need both the access level (Read or Draft writes) and rows allowed by privacy; otherwise the model is offered only the catalog tools.
- Personal columns: a bare one in the result is withheld (or redacted); one inside an expression, or anywhere under a node that renames columns (a subquery, CTE, set operation, a partitioned table's Append), refuses the query. Filtering, joining, grouping or sorting on one is refused too (it would reveal values a question at a time), as is calling a function defined in the database (its body is invisible to the plan) and reading planner statistics. A materialized view built from a personal column has all its columns counted personal.
- Markdown in answers: emphasis is dropped, `code` is set off, fenced SQL becomes a draft block. Nothing else is drawn.

## Inline edit and drafted writes (M7d)

- The inline edit is ⇧⌘I, not the board's ⌘K (the command palette). It opens as a bar in rows made above the statement, inside the editor: the text below moves down by those rows, the one place a state change moves text, because the person asked for it there and the change it proposes is read in place. It rewrites only the statement under the cursor; the change goes into the editor at once as one edit, added lines on green, removed lines struck through on red between them (no line number: they aren't text). ⌘↵ or Keep keeps it (one ⌘Z away from what was there), esc or Undo puts back what was there, new words refine it (the previous change is undone first). Until then the statement can't be typed in, run or explained. It is refused if the statement changed meanwhile. Nothing runs. The model sees the statement and the catalog, and only where the connection sends query text.
- The query toolbar has a quiet Save ⌘S beside Run (it asks for a name the first time, as ⌘S does), so saving doesn't depend on knowing the key.
- The query toolbar has a quiet Edit with AI ⇧⌘I beside Run (taking it away left nothing on screen saying the edit exists), and an empty line in a query tab also says "⇧⌘I to write or change SQL with AI" faintly while the editor has focus. A failed statement's result offers Fix it (the inline edit on the statement that failed, even in a run of several, asked to fix the server's error and hint) beside a quieter Explain this error (the assistant).
- Before anything is typed, the bar offers four changes any statement can take: Tidy the layout, Add LIMIT 100, Count the rows instead, Make it faster. Once a change is shown, it and the statement before are planned on the person's connection (the planner only, in a savepoint; the statement before only once), and the bar says what the change does: about how many rows and what cost, against what it was, in the warning colour when it costs twice as much or more. A statement that can't be planned says nothing.
- An answer's SQL in the assistant has Add to Query N while a query tab is in front: it is added below everything the tab holds, as a statement of its own (a last statement without its `;` gets one, so the two never run as one), one ⌘Z away; nothing there is replaced. Open in editor becomes New tab beside it. History's Add does the same.
- Drafted writes follow the AiAccess board's approval panel, inside the assistant's answer: the SQL, Try it (run and rolled back: "1 row would change"), Approve… (plans it: "Updates public.orders: about 120 rows", then Run it, which on production waits for the database's name and after a trial runs only if as many rows change), Open in editor, Discard. The board's before-and-after rows of a trial are not shown, only the count: showing the rows would need the statement rewritten with RETURNING, which is reading SQL, not the server. On production there is no Try it, as the board says; the plan and estimate are not shown yet.
- Approve has no ⌘↵: in the panel, ↵ belongs to the composer.
- The board's "Also refused" note (a schema change the AI suggested) is not separate: a schema change is drawn as a plain draft, and the brief tells the model it is the person's to run.

## The assistant's thread (M7d)

- The board's AskThread is a tab, not a window: the panel's expand button (the sidebar icon, as Phosphor has no ⤡ among the icons we ship) opens it in place of the panel, and "Back to side panel" closes it and opens the panel. The tab and the panel draw the same conversation; replying in either asks in both.
- Each statement the AI ran is shown whole, with what came of it. The board's result tables are not: the rows the AI saw are never kept (the thread is written to disk), so a reopened thread could not show them either.
- "Started from Visualize › weekly orders" is "Thread · connection · database": there is no Visualize screen yet.
- The facts column: Connection (and who reads run as), Model, Data sent (from the connection's privacy), Tools (catalog looks, statements run, writes approved), Cost, Where this goes. Earlier conversations are not in the tab: they have a place of their own, the rail's Chats. The board's "change" link on the model waits for Questions' Library.
- Threads are kept in Sequelizer's own file, not as Markdown files under ~/Sequelizer: they hold questions, the steps and the answers, never rows. A reopened thread is continued from its questions and answers; the steps are not sent again.
- explain_analyze asks first, in the turn, as the board shows: Allow once, Allow for this thread, Deny. Denied, nothing runs and the model is told to plan instead. The timed run keeps the read's checks, personal columns included (timing a filter on one would tell its values), and only its plan comes back. Its audit entry carries who allowed it.
- The board's "Open SQL in editor · Save as question · Pin chart" row: Open in editor is on each SQL block; saving and pinning wait for Questions and dashboards.


## Admin: sessions and locks (A1, 7a Activity)

- Admin is a rail section (wrench, ⇧⌘A) and a surface of its own, "kept apart from everyday work": it takes the place of the explorer and the tabs, edged in the warning colour along its top. Its pages are the list beside the rail (the Nav board's Admin list: Overview, Health, Sessions and locks, Maintenance, Server settings, Roles and access, This login's access), each with what its last read found (N blocking, N to do, running, N to review, limited), and who Admin is signed in as at its foot; the list reads nothing itself. The board's Work/Admin switch is the rail's SQL and Admin, and ⇧⌘A. Work's tabs and list wait as they were; ⌘W in Admin goes back to Work; SQL Admin drafts opens in a new Work tab. The status bar keeps the connection and drops Work's facts (last run, cursor) while Admin is shown. The board's Indexes to drop and Extensions rows are left out: they are Optimise's and the explorer's.
- Admin runs on a connection of its own, as the window's login unless the person chose another for Admin ("Another login…", or "Reconnect Admin as srini_rw" when a login saved for the same server exists and this one is limited). Work tabs stay on the window's login. A login typed for a saved connection is kept, with its password in the Keychain, only when the person picks "Keep it in the Keychain"; "Use srini_ro again" forgets both. A window opened from a URL without saving asks Admin's password instead of failing.
- The board's "Checked 14:06:22" is "read 14:06:22" in the status line, on this Mac's clock (SQLite gives the local offset; no time-zone dependency).
- The `pg_blocking_pids(…) = {…}` line lists only the sessions waiting on the head directly, which is what the call returns; sessions queued behind them show deeper in the tree. Postgres queues row-lock waiters behind each other, so a chain is often a tree, not the board's flat list.
- "Prevent" is on a chain whose head is idle in a transaction: it sets `idle_in_transaction_session_timeout` (1, 5 or 15 min) for the head's login or for the whole database, shown as SQL with its undo, confirmed and audited. A login that may not change other logins' defaults sees the reason and the grant in its place. It doesn't wait for Server settings.
- On production, ending or cancelling asks for the database's name, as the A1 board's rule says. The 7a board's confirm has no name field.
- A login without `pg_read_all_stats` gets "?" for the figures it can't know, not zeros. Postgres hides other logins' state and kind of session but not their database, so a hidden session is listed only when it is on this database (a background worker has none).
- V_AdminNo is "This login's access": each area (sessions, ending sessions, maintenance, server settings, roles, replication, freeze), Yes / Partly / Read / No, what the login sees there and the statement a DBA would run (quoted, version-aware: `pg_maintain` from 17, a grant per setting from 15). The tab carries a warning dot while anything is closed. Every screen also says it in place: the limited card on Sessions, the reason in place of End, the server's refusal in the confirm with the grant.
- Sessions also have quiet Cancel… and End… buttons on every row this login may signal, not only on a chain's head.
- When the head's login already has an idle-in-transaction timeout (read from the login and database defaults), the chain says so in place of Set a timeout…: that session may predate it. On 16 and later a login with CREATEROLE can still be refused for a role it doesn't hold WITH ADMIN OPTION; the refusal names that grant (with INHERIT FALSE, SET FALSE, so it gains no access), or, for the whole database, who may set it.
- A saved connection's password is read from the Keychain once per window. Admin's connection (as the window's login), each maintenance job, another database and the assistant's reads open like the window's connection, whose task keeps the password while it is open, so the person is asked once, not once per connection. Another saved login is read once, when Admin signs in as it.
- Every card that says this login is limited (Sessions, Maintenance, Server settings, New role's CREATEROLE note) offers "Reconnect Admin as …" when a login saved for this server exists, as This login's access does.
- The Work Overview's blocking line opens Admin on Sessions and locks; it never ends anything itself.

## Admin: overview, maintenance, server settings (A2)

- Overview (AdminHome): four figures (sessions in use of the maximum with active / idle in transaction / waiting; the oldest unfrozen transaction in millions or billions, with its table and how far to wraparound; the table with the most dead rows; replica lag), then "Needs an admin, most urgent first": chains of waits (Now), jobs Soon or more urgent, and the one setting worth changing, each with why, its SQL and a button to the page that deals with it. Nothing runs from the overview. Read every 10 s while shown; a calm card when nothing needs doing. The board's CPU and disk figures aren't here: Postgres has no SQL for them.
- Maintenance (V_AdminMaint): the jobs (freeze, vacuum, analyze, vacuum sooner with a per-table scale factor), each with why, the SQL, the lock and what it does to others. Run… asks first (the database's name on production), then runs on a connection of its own as Admin's login (no statement timeout, 10 s for its lock, the server stops it if the client goes): Admin keeps working, the row shows time and progress (`pg_stat_progress_vacuum`/`_analyze`) every 2 s, Stop cancels. One job at a time. Each run is audited. A vacuum that leaves its dead rows (an older transaction still sees them) says so in place of "done". The board's schedule is left out: nothing runs on a schedule.
- A login that may not run a job sees the reason in Run's place and Copy SQL, and one card over the jobs with the grant (`pg_maintain` from 17).
- Server settings (V_AdminSettings): Worth a look (with why and a common value), Changed from default (a file that sets the default again doesn't count), All with a filter (the first 100 drawn). Each shows now, default and when a change takes effect. Change… (reload or new-session settings) opens the confirm with the value typed, the exact `ALTER SYSTEM` and reload, Reset to default, and audits it. A restart setting is only copied ("not from a GUI"); a fixed one offers nothing. A login that may not change settings reads them all, with Copy SQL and one card naming the grant.

## Admin: Health (A3)

- Health (7b Health) is a tab between Overview and Sessions, read on open and every 60 s while shown.
- Where the database spends its time: the top statements from `pg_stat_statements` with login, calls, mean, rows each and a share-of-time bar (bars scale to the longest drawn row); other logins' statements a login may not read are one row ("N statements of other logins", their calls and share) and the rest one row. Clicking a statement opens its text in a new query tab: Health runs nothing.
- Spans: Since reset (the server's own totals, with the reset time), 24 h, 7 days, 30 days. A span is the difference from a reading Health keeps on this Mac (statement ids and counts, never text; at most hourly while shown; one a day after two days; dropped after 31). Until a reading that old exists the span says so, with the oldest kept; a reset after the reading says that instead. The board's p95 chart is left out: hourly readings can't give a percentile.
- The extension: not loaded (copy the `shared_preload_libraries` line and CREATE, restart not from a GUI) or loaded but not created (Create… for a superuser: confirmed, the database's name on production, audited; otherwise Copy SQL and who may). Vacuum, replication and reads still show.
- Vacuum and freeze: the oldest table to freeze (against `autovacuum_freeze_max_age` and the ~2.1 B limit) and the tables with the most dead rows (against the scale factor, "vacuumed N ago" calm). Replication: upstream lag, replicas (or hidden from this login), WAL archive with failures; one calm line when there are none. Reads: buffer cache hit, reads by kind of process (`pg_stat_io`, 16 and later, else "needs PostgreSQL 16"), temporary files and deadlocks since the database's stats reset.

## Admin: roles and access (A4)

- Roles and access (Roles board) is a tab after Server settings, with four views as a segmented bar under it: Roles, Who can see…, New role, Row security. It reads when opened and after a change (Read again by hand), never on a timer. Roles belong to the server, and the bar says so.
- Roles (V_Roles): every role but the built-in `pg_*` ones (counted under the table), logins first, groups after; signs in, member of, what it is (its comment, else superuser / login / group of N roles), and chips worth knowing: superuser, bypasses row security, creates roles, N personal columns. Admin's own login is marked. The board's last-sign-in column is left out: Postgres doesn't keep it.
- Who can see… (V_RolesWho): a table typed or picked from the tables with personal columns (those commented `[pii]`); a login × column grid of ticks (personal columns and their ticks in red, with a legend), each login's "via" (superuser, owner, the granting roles, PUBLIC, `pg_read_all_data`), logins that read nothing in one line, the first 14 columns drawn. The verdict names the logins that read every personal column and the roles that give them; "Draft a narrower grant" puts a REVOKE and column GRANT for those roles in a new query tab, run by nobody. With row security on, the grid says it is columns only.
- New role (V_RolesCreate): the form (name, login or group, password, valid until, starting group, connection and statement limits, read-only by default) beside the exact SQL; the SQL is greyed with `new_role` until a name is typed, and each field's hint or problem sits on a line that is always there. The password goes only as its SCRAM verifier. Only groups this login may grant are offered (16 and later: those it holds WITH ADMIN OPTION). Create role… confirms (the database's name on production), runs in one transaction and is audited; Copy SQL for a ticket carries BEGIN…COMMIT and the verifier, and for a login without a password the same note as the screen. A login without CREATEROLE gets Copy SQL and the grant it needs, under the button.
- Row security (V_RolesRls): each secured table with its policies (command, roles, permissive or restrictive, USING and WITH CHECK as the server prints them), who bypasses it, and "Count as <role>" for policy roles this login is a member of: a read-only transaction as that role, 10 s, rolled back, audited, "<role> sees N of ~M rows". A login that is a member of none is told why there's no count.

## The assistant when things go wrong (2026-12-12)

- A question asked while an answer is written, or before the database's tables are read, waits: "Next: …" over the composer, with an × to take it back. It is asked as soon as it can be; a newer one replaces it. Nothing typed is dropped.
- Stop, over the composer while an answer is written: what was found stays, its cost is counted, the turn is kept, and the next question starts a new conversation.
- A failure says what happened in plain words ("The provider didn't accept the key"), what to do, and the provider's own words under them. Its button opens the Settings page that fixes it (the provider, Pick a model, AI privacy…); Try again when the failure was passing (busy, unreachable, slow); New conversation when it has grown too long for the model. A reply with nothing in it is a failure, not an empty answer.
- The model is told when the tables couldn't be read, never that the database is empty; it asks one short question when a question could mean different things; it says when something withheld limits an answer; it keeps to the database and SQL; without Admin, it writes admin SQL for someone with the rights.
- The inline edit opens on an empty line too, and writes a new statement there. A reply that changes nothing says "No change". Closing the tab closes its bar.
- One word for a conversation with the assistant: conversation (the rail's short label is Chats).
- Answers draw their markdown: headings, bullet and numbered lists, quotes, small tables, **bold** in semibold and `code` set off. An answer that asks which reading you mean offers each reading as a button, in place of its list; a press asks it in the same conversation.
- The question box is a text area (`src/textarea.rs`): two rows empty, it wraps and grows to eight, then scrolls; ↵ asks, ⇧↵ or ⌥↵ starts a line, ↑ and ↓ move by row. The send button sits at its last line's end, accent once something is typed; while an answer is written and nothing is typed it is Stop.
- Answers stream: the words are drawn as they arrive (at most 20 frames a second), under "Writing…"; SQL still arriving is shown plain, with its buttons only once the step ends. Stopped or failed part-way, what arrived stays. While an answer is written, the line over the composer counts its seconds (from 3 s).
- The monthly limit: at 80% the footer says how much is spent; an answer or inline edit that reaches it part-way stops before another step and links to Settings › AI. Settings checks a typed limit and says what is wrong; an empty one removes it.
- Sizes: a question over 8,000 characters stays in the composer with what to do; each thing in Looking at goes cut to 4,000 characters, and the model is told; a conversation sends again only its last 12 questions.


## What can take the app down (2026-12-12)

- A query's results: each long value (text, JSON, bytea, arrays, `numeric`, records, extension types) is cut to 4,096 characters on the server, so a page of 256 rows holds at most 256 × 4,097 characters per long column (about 4 MiB in four-byte UTF-8, 1 MiB in ASCII) whatever the rows hold; short columns (numbers, times, ids) come as they are. A cut cell keeps its marker. The query is described first (one more round trip) and read as `SELECT … FROM (<query>) AS q(c0, c1, …)`, so its own column names, duplicates included, stay; a query that can't sit in a subquery (a data-modifying WITH) runs as written. A table's Data was already cut this way, and its peek reads a cut value whole by the row's key; a query's peek shows the cut value as the grid holds it.
- SQL the assistant writes for the person (an answer's SQL, or a new statement from the inline edit) that lists rows ends with `LIMIT 100`, or the number they name, unless it is an aggregate. Asked for everything (all rows, a download, an export), it leaves the LIMIT off and says in one line that Export, in the results, streams it to a file. It never adds a LIMIT to a statement the person wrote and asked to change. Its own reads stay at most 50 rows.
