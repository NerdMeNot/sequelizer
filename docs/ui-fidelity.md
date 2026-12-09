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
- [x] Rail: every item labelled, the list toggle labelled ⌘B.
- [x] History tab lists this connection's runs from the history store.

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
      filter.

Differences, the app over the boards:
- The list is in the SQL section; there is no separate Explore section on
  the rail yet, nor Saved, Boards, Optimise or Admin.
- ⌘P "everything" search is not built; the filter's caption says
  "Elsewhere in this database" instead.
- Right-click pins or unpins (the boards' full menu: copy name, generate
  SQL, export, ask about it, comes later). Dragging a name into the editor is
  not built.
- A click opens the data (or definition) as a statement in a query tab, not
  the table tab with sub-tabs: that is M3. Types and aggregates open nothing
  yet; their peek says so.
- Peek shows columns for tables only (the completion catalog's); views say
  their columns show when opened.
- Switching database reconnects a saved connection with its Keychain
  password; an unsaved one can't switch (it keeps no password).
- Editing in the preview tab does not yet keep it.
- Event triggers (database-level) are not listed.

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
- [x] The macOS menu bar: Sequelizer, File, Edit, View, Query, Window.

Differences, the app over the boards:
- "Start a local one" (Docker) and "Found on this Mac" are not built: both
  need discovery work that no other screen uses yet.
- Welcome has no page dots: it is one page.
- Safety shows the environment and what the assistant may do; the boards'
  Writes and Timeout rows wait for per-connection safety settings (M7).
- Pick up where you left off lists recent runs but they don't open yet.
- The Edit menu carries the editor's actions only; there is no Help menu yet.
- A work window whose connection fails has no Reconnect button yet.

## New connection and Test (NewConn, ConnTest, V_Test*)

- [x] Test is a list of the checks it made, in order, each with its time
      (DNS, SSH tunnel, TCP, TLS, sign in, version, privileges, extensions,
      clock), stopping at the one that failed, saying what was tried and why
      beside it; "Ready to save" with Save and open; "What this login can see".
- [x] An SSH bastion whose key is unknown shows its SHA-256 fingerprint and
      "Trust this key and retry"; trusted keys are kept per host and port.
- [x] Reach by Host & port, URL or SSH tunnel (ssh-agent or a key file
      without a passphrase).

Differences, the app over the boards:
- NewConn's Safety and Assistant cards wait for M7; the form keeps "Test
  before saving" on the right.
- The SSH tab's long note wraps one word past the card's edge (a text
  measuring quirk; the other notes wrap correctly).
- Not built: passphrase-protected key files (ssh-agent holds those), SSH
  host certificates, and TLS channel binding.
