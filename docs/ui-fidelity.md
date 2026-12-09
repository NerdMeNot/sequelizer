# The app against the storyboard

Each screen that exists, compared with its board, rendered side by side.
A line is ticked when the app matches the board, or says why it differs.
Boards: the storyboard canvas, `project/*.dc.html`.

## Work window (Editor, V_EdEmpty, V_EdRunning, V_EdError, V_EdAc, V_EdMulti)

- [x] Type: SQL and data 12 px JetBrains Mono, code line pitch 21 px, grid rows 28 px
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

## Explorer (Nav, ExplorerStates, UXExplorer)

- [ ] The sidebar is the explorer, not the connection list: database ▾ / schema ▾
      scope, a filter, kind tabs with counts, PINNED, then every table with a
      size bar and row estimate; a hint along its foot.

## Connections (Connections, V_ConnEmpty, V_ConnDark, V_ConnLost)

- [ ] Connections is its own window: a filter, connections grouped by
      environment, each with its host, version and when it was last used or
      that it is open; a detail pane (Connection, Safety, Pick up where you
      left off) with Edit, Duplicate and Open window.
- [ ] Each connection opens its own work window.
- [ ] No connections yet: "Connect to your first database", three ways to start.

## New connection and Test (NewConn, ConnTest, V_Test*)

- [ ] Test is a list of the checks it made, in order, each with its time
      (DNS, TCP, TLS, sign in, version), stopping at the one that failed and
      saying why beside it; "Ready to save" with Save and open.
