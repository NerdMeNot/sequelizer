//! The store's tables, and moving an older file up to date.
//!
//! Each migration runs once, in order, inside a transaction; `user_version`
//! records how far a file has come. A file from a newer build is refused
//! rather than guessed at.

use rusqlite::{Connection, TransactionBehavior};

use crate::{Error, Result};

const MIGRATIONS: &[&str] = &[
    // 1: history with full-text search, audit log, table memory, catalog cache.
    "
    CREATE TABLE history (
        id          INTEGER PRIMARY KEY,
        connection  TEXT    NOT NULL,
        database    TEXT    NOT NULL,
        ran_at      INTEGER NOT NULL DEFAULT (unixepoch()),
        sql         TEXT    NOT NULL,
        actor       TEXT    NOT NULL CHECK (actor IN ('person', 'ai')),
        duration_ms INTEGER NOT NULL,
        rows        INTEGER,
        error       TEXT
    );
    CREATE INDEX history_newest ON history (connection, database, ran_at DESC);

    CREATE VIRTUAL TABLE history_text USING fts5 (sql, content = 'history', content_rowid = 'id');
    CREATE TRIGGER history_text_add AFTER INSERT ON history BEGIN
        INSERT INTO history_text (rowid, sql) VALUES (new.id, new.sql);
    END;
    CREATE TRIGGER history_text_drop AFTER DELETE ON history BEGIN
        INSERT INTO history_text (history_text, rowid, sql) VALUES ('delete', old.id, old.sql);
    END;

    CREATE TABLE audit (
        id          INTEGER PRIMARY KEY,
        at          INTEGER NOT NULL DEFAULT (unixepoch()),
        connection  TEXT    NOT NULL,
        database    TEXT    NOT NULL,
        actor       TEXT    NOT NULL CHECK (actor IN ('person', 'ai')),
        surface     TEXT    NOT NULL CHECK (surface IN ('work', 'admin')),
        sql         TEXT    NOT NULL,
        question    TEXT,
        approved_by TEXT,
        outcome     TEXT    NOT NULL
    );
    CREATE INDEX audit_newest ON audit (connection, database, at DESC);
    CREATE TRIGGER audit_no_update BEFORE UPDATE ON audit BEGIN
        SELECT RAISE(ABORT, 'the audit log is append-only');
    END;
    CREATE TRIGGER audit_no_delete BEFORE DELETE ON audit BEGIN
        SELECT RAISE(ABORT, 'the audit log is append-only');
    END;

    CREATE TABLE memory (
        id          INTEGER PRIMARY KEY,
        connection  TEXT    NOT NULL,
        database    TEXT    NOT NULL,
        schema      TEXT    NOT NULL,
        tbl         TEXT    NOT NULL,
        note        TEXT    NOT NULL,
        created_at  INTEGER NOT NULL DEFAULT (unixepoch())
    );
    CREATE INDEX memory_by_table ON memory (connection, database, schema, tbl);

    CREATE TABLE ctx_meta (
        connection  TEXT    NOT NULL,
        database    TEXT    NOT NULL,
        fingerprint TEXT    NOT NULL,
        saved_at    INTEGER NOT NULL DEFAULT (unixepoch()),
        PRIMARY KEY (connection, database)
    ) WITHOUT ROWID;
    CREATE TABLE ctx_table (
        connection   TEXT    NOT NULL,
        database     TEXT    NOT NULL,
        schema       TEXT    NOT NULL,
        tbl          TEXT    NOT NULL,
        comment      TEXT,
        row_estimate INTEGER,
        uses         INTEGER NOT NULL,
        PRIMARY KEY (connection, database, schema, tbl),
        FOREIGN KEY (connection, database) REFERENCES ctx_meta ON DELETE CASCADE
    ) WITHOUT ROWID;
    CREATE TABLE ctx_column (
        connection  TEXT    NOT NULL,
        database    TEXT    NOT NULL,
        schema      TEXT    NOT NULL,
        tbl         TEXT    NOT NULL,
        position    INTEGER NOT NULL,
        name        TEXT    NOT NULL,
        type_name   TEXT    NOT NULL,
        comment     TEXT,
        PRIMARY KEY (connection, database, schema, tbl, position),
        FOREIGN KEY (connection, database, schema, tbl) REFERENCES ctx_table ON DELETE CASCADE
    ) WITHOUT ROWID;
    CREATE TABLE ctx_reference (
        connection    TEXT    NOT NULL,
        database      TEXT    NOT NULL,
        schema        TEXT    NOT NULL,
        tbl           TEXT    NOT NULL,
        ordinal       INTEGER NOT NULL,
        position      INTEGER NOT NULL,
        col           TEXT    NOT NULL,
        target_schema TEXT    NOT NULL,
        target_tbl    TEXT    NOT NULL,
        target_col    TEXT    NOT NULL,
        PRIMARY KEY (connection, database, schema, tbl, ordinal, position),
        FOREIGN KEY (connection, database, schema, tbl) REFERENCES ctx_table ON DELETE CASCADE
    ) WITHOUT ROWID;
    ",
    // 2: names may carry a database (`qualifier`, '' when they don't), for
    // engines whose names reach across databases. The ctx_* tables are only
    // a cache, so they are rebuilt empty: the next connect reads the
    // catalog again. Clearing ctx_meta too keeps a stale fingerprint from
    // vouching for a catalog that is no longer there.
    "
    DROP TABLE ctx_reference;
    DROP TABLE ctx_column;
    DROP TABLE ctx_table;
    DELETE FROM ctx_meta;
    CREATE TABLE ctx_table (
        connection   TEXT    NOT NULL,
        database     TEXT    NOT NULL,
        qualifier    TEXT    NOT NULL,
        schema       TEXT    NOT NULL,
        tbl          TEXT    NOT NULL,
        comment      TEXT,
        row_estimate INTEGER,
        uses         INTEGER NOT NULL,
        PRIMARY KEY (connection, database, qualifier, schema, tbl),
        FOREIGN KEY (connection, database) REFERENCES ctx_meta ON DELETE CASCADE
    ) WITHOUT ROWID;
    CREATE TABLE ctx_column (
        connection  TEXT    NOT NULL,
        database    TEXT    NOT NULL,
        qualifier   TEXT    NOT NULL,
        schema      TEXT    NOT NULL,
        tbl         TEXT    NOT NULL,
        position    INTEGER NOT NULL,
        name        TEXT    NOT NULL,
        type_name   TEXT    NOT NULL,
        comment     TEXT,
        PRIMARY KEY (connection, database, qualifier, schema, tbl, position),
        FOREIGN KEY (connection, database, qualifier, schema, tbl) REFERENCES ctx_table ON DELETE CASCADE
    ) WITHOUT ROWID;
    CREATE TABLE ctx_reference (
        connection    TEXT    NOT NULL,
        database      TEXT    NOT NULL,
        qualifier     TEXT    NOT NULL,
        schema        TEXT    NOT NULL,
        tbl           TEXT    NOT NULL,
        ordinal       INTEGER NOT NULL,
        position      INTEGER NOT NULL,
        col           TEXT    NOT NULL,
        target_qualifier TEXT NOT NULL,
        target_schema TEXT    NOT NULL,
        target_tbl    TEXT    NOT NULL,
        target_col    TEXT    NOT NULL,
        PRIMARY KEY (connection, database, qualifier, schema, tbl, ordinal, position),
        FOREIGN KEY (connection, database, qualifier, schema, tbl) REFERENCES ctx_table ON DELETE CASCADE
    ) WITHOUT ROWID;
    ",
    // 3: saved connections. Passwords are never here: they live in the
    // Keychain, under the connection's id.
    "
    CREATE TABLE saved_connection (
        id           INTEGER PRIMARY KEY,
        name         TEXT    NOT NULL UNIQUE,
        engine       TEXT    NOT NULL,
        host         TEXT    NOT NULL,
        port         INTEGER NOT NULL,
        database     TEXT    NOT NULL,
        login        TEXT    NOT NULL,
        tls          TEXT    NOT NULL,
        environment  TEXT    NOT NULL,
        ai_access    TEXT    NOT NULL,
        created_at   INTEGER NOT NULL,
        last_used_at INTEGER
    );
    ",
    // 4: reaching a connection through an SSH bastion, and the bastion host
    // keys the person trusted. No private key is ever here: `ssh_key` is a
    // file's path, NULL meaning ssh-agent's keys. Also the server version
    // last seen, for the list, and the app's own settings.
    "
    ALTER TABLE saved_connection ADD COLUMN server_version TEXT;
    CREATE TABLE setting (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    ) WITHOUT ROWID;
    ALTER TABLE saved_connection ADD COLUMN ssh_host TEXT;
    ALTER TABLE saved_connection ADD COLUMN ssh_port INTEGER;
    ALTER TABLE saved_connection ADD COLUMN ssh_user TEXT;
    ALTER TABLE saved_connection ADD COLUMN ssh_key  TEXT;
    CREATE TABLE ssh_host_key (
        host        TEXT    NOT NULL,
        port        INTEGER NOT NULL,
        fingerprint TEXT    NOT NULL,
        trusted_at  INTEGER NOT NULL DEFAULT (unixepoch()),
        PRIMARY KEY (host, port, fingerprint)
    ) WITHOUT ROWID;
    ",
    // 5: objects pinned to the top of the explorer, per connection and
    // database, in the order they were pinned.
    "
    CREATE TABLE pinned (
        connection TEXT    NOT NULL,
        database   TEXT    NOT NULL,
        schema     TEXT    NOT NULL,
        name       TEXT    NOT NULL,
        kind       TEXT    NOT NULL,
        pinned_at  INTEGER NOT NULL DEFAULT (unixepoch()),
        -- A rowid table: the rowid keeps the order pins were made in,
        -- which a timestamp in seconds cannot.
        UNIQUE (connection, database, schema, name, kind)
    );
    ",
    // 6: objects opened lately, per connection and database, for ⌘P with
    // nothing typed. Names only, never contents; the newest has the
    // highest rowid, and only the last few are kept.
    "
    CREATE TABLE recent_object (
        connection TEXT NOT NULL,
        database   TEXT NOT NULL,
        schema     TEXT NOT NULL,
        name       TEXT NOT NULL,
        kind       TEXT NOT NULL,
        UNIQUE (connection, database, schema, name, kind)
    );
    ",
    // 7: SQL the person saved by name, per connection and database.
    // `touched` orders them newest first: seconds alone can tie.
    "
    CREATE TABLE saved_sql (
        id         INTEGER PRIMARY KEY,
        connection TEXT    NOT NULL,
        database   TEXT    NOT NULL,
        name       TEXT    NOT NULL,
        sql        TEXT    NOT NULL,
        saved_at   INTEGER NOT NULL DEFAULT (unixepoch()),
        touched    INTEGER NOT NULL,
        UNIQUE (connection, database, name)
    );
    ",
    // 8: the overview's readings (a database's size and its largest
    // tables, at most hourly, kept five weeks) for growth a day, and the
    // structure changes seen between catalog reads.
    "
    CREATE TABLE reading (
        id         INTEGER PRIMARY KEY,
        connection TEXT    NOT NULL,
        database   TEXT    NOT NULL,
        at         INTEGER NOT NULL,
        bytes      INTEGER NOT NULL,
        next_xid   INTEGER
    );
    CREATE INDEX reading_by_scope ON reading (connection, database, at);
    CREATE TABLE reading_table (
        reading  INTEGER NOT NULL REFERENCES reading (id) ON DELETE CASCADE,
        schema   TEXT    NOT NULL,
        name     TEXT    NOT NULL,
        bytes    INTEGER NOT NULL,
        inserted INTEGER
    );
    CREATE INDEX reading_table_by_reading ON reading_table (reading);
    CREATE TABLE structure_change (
        id         INTEGER PRIMARY KEY,
        connection TEXT    NOT NULL,
        database   TEXT    NOT NULL,
        at         INTEGER NOT NULL,
        what       TEXT    NOT NULL
    );
    CREATE INDEX structure_change_by_scope ON structure_change (connection, database, at);
    ",
    // 9: AI providers the person set up, and what each answer used. A
    // provider's key is in the Keychain, never here: `key_from` says only
    // where it is read from. `ai_use` is one row per request, so a month's
    // spend is a sum over a range of `at`.
    "
    CREATE TABLE ai_provider (
        vendor       TEXT    PRIMARY KEY,
        key_from     TEXT    NOT NULL,
        address      TEXT,
        added_at     INTEGER NOT NULL DEFAULT (unixepoch()),
        checked_at   INTEGER,
        check_model  TEXT,
        check_reply  TEXT,
        check_ms     INTEGER,
        check_usd    REAL
    ) WITHOUT ROWID;
    CREATE TABLE ai_use (
        id          INTEGER PRIMARY KEY,
        at          INTEGER NOT NULL,
        job         TEXT    NOT NULL,
        model       TEXT    NOT NULL,
        tokens_in   INTEGER,
        tokens_out  INTEGER,
        cost_usd    REAL
    );
    CREATE INDEX ai_use_by_at ON ai_use (at);
    ",
    // 10: what the assistant may send about each connection, and the AI's
    // own login on it. A connection without a row has its environment's
    // defaults. The login's password is in the Keychain, never here;
    // `login_schemas` is the schemas it was granted, one per line.
    "
    CREATE TABLE connection_ai (
        connection       INTEGER PRIMARY KEY
                         REFERENCES saved_connection (id) ON DELETE CASCADE,
        query_text       INTEGER NOT NULL,
        sample_rows      INTEGER NOT NULL,
        personal         TEXT    NOT NULL,
        login            TEXT,
        login_schemas    TEXT,
        login_checked_at INTEGER
    ) WITHOUT ROWID;
    ",
    // 11: the assistant's threads, kept so they can be read again and
    // continued: questions, the steps the AI took (statements, not rows)
    // and its answers.
    "
    CREATE TABLE thread (
        id          INTEGER PRIMARY KEY,
        connection  TEXT    NOT NULL,
        database    TEXT    NOT NULL,
        title       TEXT    NOT NULL,
        started_at  INTEGER NOT NULL
    );
    CREATE INDEX thread_by_scope ON thread (connection, database, id);
    CREATE TABLE thread_turn (
        id            INTEGER PRIMARY KEY,
        thread        INTEGER NOT NULL REFERENCES thread (id) ON DELETE CASCADE,
        question      TEXT    NOT NULL,
        answer        TEXT    NOT NULL,
        model         TEXT    NOT NULL,
        input_tokens  INTEGER,
        output_tokens INTEGER,
        cost_usd      REAL
    );
    CREATE INDEX thread_turn_by_thread ON thread_turn (thread, id);
    CREATE TABLE thread_step (
        id    INTEGER PRIMARY KEY,
        turn  INTEGER NOT NULL REFERENCES thread_turn (id) ON DELETE CASCADE,
        kind  TEXT    NOT NULL,
        name  TEXT    NOT NULL,
        text  TEXT    NOT NULL,
        said  TEXT    NOT NULL,
        ok    INTEGER NOT NULL
    );
    CREATE INDEX thread_step_by_turn ON thread_step (turn, id);
    ",
    // 12: the login Admin signs in as on a saved connection, when it isn't
    // the connection's own. Its password is in the Keychain, never here.
    "
    CREATE TABLE connection_admin (
        connection INTEGER PRIMARY KEY
                   REFERENCES saved_connection (id) ON DELETE CASCADE,
        login      TEXT    NOT NULL
    ) WITHOUT ROWID;
    ",
    // 13: Admin's Health keeps a reading of a server's statement totals at
    // most hourly while it is shown, so it can tell what happened over a
    // day or a week. Statement ids and counts only: never their text.
    "
    CREATE TABLE health_reading (
        server       TEXT    NOT NULL,
        taken        INTEGER NOT NULL,
        reset        INTEGER,
        calls        INTEGER NOT NULL,
        total_ms     REAL    NOT NULL,
        count        INTEGER NOT NULL,
        hidden_calls INTEGER NOT NULL,
        hidden_ms    REAL    NOT NULL,
        hidden_count INTEGER NOT NULL,
        PRIMARY KEY (server, taken)
    ) WITHOUT ROWID;
    CREATE TABLE health_statement (
        server   TEXT    NOT NULL,
        taken    INTEGER NOT NULL,
        id       INTEGER NOT NULL,
        calls    INTEGER NOT NULL,
        total_ms REAL    NOT NULL,
        PRIMARY KEY (server, taken, id),
        FOREIGN KEY (server, taken) REFERENCES health_reading ON DELETE CASCADE
    ) WITHOUT ROWID;
    ",
    // 14: what people and the AI write about a database and its tables,
    // one text each with every version, and the change the AI proposes,
    // waiting for a person. The notes kept so far become each table's
    // first text, in the order they were noted.
    "
    CREATE TABLE knowledge (
        id         INTEGER PRIMARY KEY,
        connection TEXT    NOT NULL,
        database   TEXT    NOT NULL,
        schema     TEXT    NOT NULL,
        tbl        TEXT    NOT NULL,
        text       TEXT    NOT NULL,
        shape      TEXT,
        by_ai      INTEGER NOT NULL,
        what       TEXT    NOT NULL,
        at         INTEGER NOT NULL
    );
    CREATE INDEX knowledge_by_table ON knowledge (connection, database, schema, tbl, id);
    CREATE TABLE knowledge_proposal (
        connection TEXT    NOT NULL,
        database   TEXT    NOT NULL,
        schema     TEXT    NOT NULL,
        tbl        TEXT    NOT NULL,
        base       INTEGER,
        text       TEXT    NOT NULL,
        why        TEXT    NOT NULL,
        at         INTEGER NOT NULL,
        PRIMARY KEY (connection, database, schema, tbl)
    ) WITHOUT ROWID;
    INSERT INTO knowledge (connection, database, schema, tbl, text, shape, by_ai, what, at)
        SELECT connection, database, schema, tbl,
               '## Watch out for' || char(10) || group_concat('- ' || note, char(10) ORDER BY id),
               NULL, 0, 'Your notes from before', max(created_at)
        FROM memory GROUP BY connection, database, schema, tbl;
    DROP TABLE memory;
    ",
    // 15: environments are the person's own: named as their team names
    // them, in pipeline order, each of one kind (protected, shared,
    // personal) that decides what Sequelizer allows. Today's four become
    // the first rows, and each saved connection points at one.
    "
    CREATE TABLE environment (
        id         INTEGER PRIMARY KEY,
        name       TEXT    NOT NULL UNIQUE COLLATE NOCASE,
        protection TEXT    NOT NULL,
        hue        TEXT    NOT NULL,
        position   INTEGER NOT NULL
    );
    INSERT INTO environment (id, name, protection, hue, position) VALUES
        (1, 'local',       'personal',  'grey',  0),
        (2, 'development', 'shared',    'blue',  1),
        (3, 'staging',     'shared',    'amber', 2),
        (4, 'production',  'protected', 'red',   3);
    ALTER TABLE saved_connection ADD COLUMN environment_id INTEGER REFERENCES environment (id);
    UPDATE saved_connection
        SET environment_id = (SELECT id FROM environment WHERE name = saved_connection.environment);
    UPDATE saved_connection SET environment_id = 4 WHERE environment_id IS NULL;
    ALTER TABLE saved_connection DROP COLUMN environment;
    ",
    // 16: a database people work with (orders) is a group of saved
    // connections, one per environment, and any read replicas. Each saved
    // connection is in exactly one; those saved before stand alone, each
    // in its own, named after its database: Sequelizer never joins two by
    // their names alone.
    "
    CREATE TABLE database_group (
        id         INTEGER PRIMARY KEY,
        name       TEXT    NOT NULL,
        created_at INTEGER NOT NULL
    );
    ALTER TABLE saved_connection ADD COLUMN group_id INTEGER REFERENCES database_group (id);
    ALTER TABLE saved_connection ADD COLUMN replica INTEGER NOT NULL DEFAULT 0;
    INSERT INTO database_group (id, name, created_at)
        SELECT id, database, created_at FROM saved_connection;
    UPDATE saved_connection SET group_id = id;
    ",
    // 17: a connection the person kept apart from a database it looked
    // like is not asked about that database again.
    "
    CREATE TABLE group_kept_apart (
        connection INTEGER NOT NULL REFERENCES saved_connection (id) ON DELETE CASCADE,
        group_id   INTEGER NOT NULL REFERENCES database_group (id) ON DELETE CASCADE,
        PRIMARY KEY (connection, group_id)
    ) WITHOUT ROWID;
    ",
    // 18: what is known about a database is its own, not one
    // connection's: the texts written on a saved connection's database
    // move to its database's key ('database:<id>'), shared by all its
    // environments. Two texts for one table keep every version; the
    // newest is today's.
    "
    UPDATE knowledge SET
        connection = 'database:' || (SELECT c.group_id FROM saved_connection c
                                     WHERE c.name = knowledge.connection
                                       AND c.database = knowledge.database),
        database = ''
    WHERE EXISTS (SELECT 1 FROM saved_connection c
                  WHERE c.name = knowledge.connection AND c.database = knowledge.database);
    UPDATE OR REPLACE knowledge_proposal SET
        connection = 'database:' || (SELECT c.group_id FROM saved_connection c
                                     WHERE c.name = knowledge_proposal.connection
                                       AND c.database = knowledge_proposal.database),
        database = ''
    WHERE EXISTS (SELECT 1 FROM saved_connection c
                  WHERE c.name = knowledge_proposal.connection
                    AND c.database = knowledge_proposal.database);
    ",
    // 19: where each saved connection's password comes from: the system's
    // store (as before), asked each time, libpq's files, or a command.
    "
    ALTER TABLE saved_connection ADD COLUMN password_from TEXT NOT NULL DEFAULT 'system';
    ",
    // 20: values kept for questions, a column at a time, switched on by a
    // person for one environment (its connection and database); other
    // words for those values, the team's, kept under the database's key
    // and meaning one value each across it; and verified queries, kept
    // by a person under the database's key, for every environment.
    "
    CREATE TABLE value_column (
        connection TEXT    NOT NULL,
        database   TEXT    NOT NULL,
        schema     TEXT    NOT NULL,
        tbl        TEXT    NOT NULL,
        col        TEXT    NOT NULL,
        vals       TEXT    NOT NULL,
        complete   INTEGER NOT NULL,
        by_who     TEXT    NOT NULL,
        built_at   INTEGER NOT NULL,
        PRIMARY KEY (connection, database, schema, tbl, col)
    ) WITHOUT ROWID;
    CREATE TABLE value_word (
        connection TEXT    NOT NULL,
        database   TEXT    NOT NULL,
        word       TEXT    NOT NULL COLLATE NOCASE,
        schema     TEXT    NOT NULL,
        tbl        TEXT    NOT NULL,
        col        TEXT    NOT NULL,
        value      TEXT    NOT NULL,
        PRIMARY KEY (connection, database, word)
    ) WITHOUT ROWID;
    CREATE TABLE verified_query (
        id         INTEGER PRIMARY KEY,
        connection TEXT    NOT NULL,
        database   TEXT    NOT NULL,
        name       TEXT    NOT NULL,
        phrasings  TEXT    NOT NULL,
        sql        TEXT    NOT NULL,
        by_who     TEXT    NOT NULL,
        at         INTEGER NOT NULL,
        uses       INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX verified_by_database ON verified_query (connection, database);
    ",
    // TLS files the person chose for a connection, copied in: the server's
    // CA certificate and a client certificate (its key is a secret, kept
    // with the passwords). Read only when connecting.
    "
    CREATE TABLE connection_tls (
        connection_id INTEGER PRIMARY KEY
            REFERENCES saved_connection (id) ON DELETE CASCADE,
        ca            BLOB,
        ca_name       TEXT,
        client_cert   BLOB,
        client_name   TEXT
    );
    ",
    // One login per connection (the person decided, 2026-12-13): Work,
    // Admin and the AI all use the login the connection was set up with.
    // The AI's own login and Admin's other login go; their passwords leave
    // the secrets file as each connection is next edited or forgotten.
    "
    DROP TABLE connection_admin;
    ALTER TABLE connection_ai DROP COLUMN login;
    ALTER TABLE connection_ai DROP COLUMN login_schemas;
    ALTER TABLE connection_ai DROP COLUMN login_checked_at;
    ",
    // What the AI may read on a connection, within what its login can:
    // schemas and schema.tables as typed (`AiScope::text`), or NULL for
    // everything.
    "
    ALTER TABLE connection_ai ADD COLUMN scope TEXT;
    ",
    // The Atlas: where each fact came from and where it was checked, what
    // answers keep guessing, and how well the database was understood
    // each day. Keyed as knowledge is (the database, its facts' table and
    // field); the database's own facts at schema '' and table ''.
    "
    CREATE TABLE atlas_mark (
        connection TEXT    NOT NULL,
        database   TEXT    NOT NULL,
        schema     TEXT    NOT NULL,
        tbl        TEXT    NOT NULL,
        field      TEXT    NOT NULL,
        source     TEXT    NOT NULL,
        by_who     TEXT,
        at         INTEGER NOT NULL,
        evidence   TEXT    NOT NULL DEFAULT '',
        PRIMARY KEY (connection, database, schema, tbl, field)
    ) WITHOUT ROWID;
    CREATE TABLE atlas_check (
        connection  TEXT    NOT NULL,
        database    TEXT    NOT NULL,
        schema      TEXT    NOT NULL,
        tbl         TEXT    NOT NULL,
        field       TEXT    NOT NULL,
        environment TEXT    NOT NULL,
        at          INTEGER NOT NULL,
        ok          INTEGER NOT NULL,
        note        TEXT    NOT NULL,
        PRIMARY KEY (connection, database, schema, tbl, field, environment)
    ) WITHOUT ROWID;
    CREATE TABLE atlas_guess (
        connection TEXT    NOT NULL,
        database   TEXT    NOT NULL,
        subject    TEXT    NOT NULL,
        schema     TEXT    NOT NULL,
        tbl        TEXT    NOT NULL,
        times      INTEGER NOT NULL,
        last_at    INTEGER NOT NULL,
        PRIMARY KEY (connection, database, subject)
    ) WITHOUT ROWID;
    CREATE TABLE atlas_reading (
        connection TEXT    NOT NULL,
        database   TEXT    NOT NULL,
        day        INTEGER NOT NULL,
        percent    INTEGER NOT NULL,
        PRIMARY KEY (connection, database, day)
    ) WITHOUT ROWID;
    ",
    // The tabs each saved connection's window had open, so it opens where
    // it was left. A query's text is here, run or not; never its rows.
    "
    CREATE TABLE open_tab (
        connection INTEGER NOT NULL REFERENCES saved_connection (id) ON DELETE CASCADE,
        position   INTEGER NOT NULL,
        active     INTEGER NOT NULL,
        kind       TEXT    NOT NULL,
        schema     TEXT    NOT NULL,
        title      TEXT,
        sql        TEXT    NOT NULL,
        cursor     INTEGER NOT NULL,
        number     INTEGER NOT NULL,
        saved      INTEGER,
        carried    TEXT,
        PRIMARY KEY (connection, position)
    ) WITHOUT ROWID;
    ",
    // A conversation the person keeps at the top of the list.
    "
    ALTER TABLE thread ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;
    ",
    // Whether the AI's reads run without asking, where it may run them.
    "
    ALTER TABLE connection_ai ADD COLUMN unasked INTEGER NOT NULL DEFAULT 0;
    ",
    // Whether what is known of a table fits each environment: where a fact
    // was written (NULL for those kept before: not known), what the
    // server's statistics say there of the columns that can be compared
    // (never a personal one's), and what a person said of a line that
    // differs.
    "
    ALTER TABLE atlas_mark ADD COLUMN environment INTEGER;
    -- An id may be used again by an environment added later.
    CREATE TRIGGER environment_gone AFTER DELETE ON environment BEGIN
        UPDATE atlas_mark SET environment = NULL WHERE environment = OLD.id;
    END;
    CREATE TABLE column_stat (
        connection  TEXT    NOT NULL,
        database    TEXT    NOT NULL,
        environment INTEGER NOT NULL REFERENCES environment (id) ON DELETE CASCADE,
        schema      TEXT    NOT NULL,
        tbl         TEXT    NOT NULL,
        col         TEXT    NOT NULL,
        type_name   TEXT    NOT NULL,
        was_read    INTEGER NOT NULL,
        n_distinct  REAL,
        nulls       REAL,
        low         REAL,
        middle      REAL,
        high        REAL,
        decimals    INTEGER,
        common      TEXT    NOT NULL,
        at          INTEGER NOT NULL,
        PRIMARY KEY (connection, database, environment, schema, tbl, col)
    ) WITHOUT ROWID;
    CREATE TABLE fit_choice (
        connection  TEXT    NOT NULL,
        database    TEXT    NOT NULL,
        environment INTEGER NOT NULL REFERENCES environment (id) ON DELETE CASCADE,
        schema      TEXT    NOT NULL,
        tbl         TEXT    NOT NULL,
        line        TEXT    NOT NULL,
        choice      TEXT    NOT NULL,
        instead     TEXT    NOT NULL DEFAULT '',
        at          INTEGER NOT NULL,
        PRIMARY KEY (connection, database, environment, schema, tbl, line)
    ) WITHOUT ROWID;
    ",
    // Whether AI is turned off for a connection. The app's own switch is a
    // setting.
    "
    ALTER TABLE connection_ai ADD COLUMN off INTEGER NOT NULL DEFAULT 0;
    ",
    // What changed, as data beside the sentence, one thing a row: when the
    // catalog had been read before it, and whether a person has seen it
    // (those kept until now count as seen).
    "
    ALTER TABLE ctx_meta ADD COLUMN read_at INTEGER;
    ALTER TABLE structure_change ADD COLUMN since INTEGER;
    ALTER TABLE structure_change ADD COLUMN kind TEXT;
    ALTER TABLE structure_change ADD COLUMN schema TEXT;
    ALTER TABLE structure_change ADD COLUMN tbl TEXT;
    ALTER TABLE structure_change ADD COLUMN col TEXT;
    ALTER TABLE structure_change ADD COLUMN was TEXT;
    ALTER TABLE structure_change ADD COLUMN now TEXT;
    ALTER TABLE structure_change ADD COLUMN seen INTEGER NOT NULL DEFAULT 1;
    ",
    // Questions: queries worth keeping, one set for a database's every
    // environment. A folder is a name on each question in it, so none is
    // ever empty. Every change to what a question asks is a version, the
    // highest number the one in force.
    "
    CREATE TABLE question (
        id           INTEGER PRIMARY KEY,
        connection   TEXT    NOT NULL,
        database     TEXT    NOT NULL,
        folder       TEXT    NOT NULL DEFAULT '',
        name         TEXT    NOT NULL,
        answers      TEXT    NOT NULL DEFAULT '',
        starred      INTEGER NOT NULL DEFAULT 0,
        came         TEXT    NOT NULL,
        thread       INTEGER REFERENCES thread (id) ON DELETE SET NULL,
        chart        TEXT    NOT NULL,
        stands_above REAL,
        line_at      REAL,
        line_word    TEXT    NOT NULL DEFAULT '',
        before       INTEGER NOT NULL DEFAULT 0,
        created_at   INTEGER NOT NULL DEFAULT (unixepoch()),
        ran_at       INTEGER
    );
    CREATE INDEX question_by_scope ON question (connection, database, name);
    CREATE TABLE question_version (
        question INTEGER NOT NULL REFERENCES question (id) ON DELETE CASCADE,
        number   INTEGER NOT NULL,
        at       INTEGER NOT NULL DEFAULT (unixepoch()),
        said     TEXT    NOT NULL,
        sql      TEXT    NOT NULL,
        built    TEXT,
        PRIMARY KEY (question, number)
    ) WITHOUT ROWID;
    CREATE TABLE question_blank (
        question     INTEGER NOT NULL,
        version      INTEGER NOT NULL,
        position     INTEGER NOT NULL,
        name         TEXT    NOT NULL,
        called       TEXT    NOT NULL,
        accepts      TEXT    NOT NULL,
        source       TEXT,
        many         INTEGER NOT NULL,
        starts       TEXT    NOT NULL,
        may_be_empty INTEGER NOT NULL,
        changes      INTEGER NOT NULL,
        PRIMARY KEY (question, version, position),
        FOREIGN KEY (question, version)
            REFERENCES question_version (question, number) ON DELETE CASCADE
    ) WITHOUT ROWID;
    ",
    // Dashboards: questions side by side, one set for a database's every
    // environment. A tile goes with its question. What a filter fills in,
    // and what a tile's own filters hold, are kept only where a person
    // said so.
    "
    CREATE TABLE dashboard (
        id         INTEGER PRIMARY KEY,
        connection TEXT    NOT NULL,
        database   TEXT    NOT NULL,
        name       TEXT    NOT NULL,
        created_at INTEGER NOT NULL DEFAULT (unixepoch())
    );
    CREATE INDEX dashboard_by_scope ON dashboard (connection, database, name);
    CREATE TABLE dashboard_filter (
        dashboard INTEGER NOT NULL REFERENCES dashboard (id) ON DELETE CASCADE,
        position  INTEGER NOT NULL,
        name      TEXT    NOT NULL,
        called    TEXT    NOT NULL,
        accepts   TEXT    NOT NULL,
        source    TEXT,
        many      INTEGER NOT NULL,
        starts    TEXT    NOT NULL,
        PRIMARY KEY (dashboard, position)
    ) WITHOUT ROWID;
    CREATE TABLE dashboard_tile (
        dashboard    INTEGER NOT NULL REFERENCES dashboard (id) ON DELETE CASCADE,
        tile         INTEGER NOT NULL,
        x            INTEGER NOT NULL,
        y            INTEGER NOT NULL,
        w            INTEGER NOT NULL,
        h            INTEGER NOT NULL,
        kind         TEXT    NOT NULL,
        words        TEXT    NOT NULL DEFAULT '',
        question     INTEGER REFERENCES question (id) ON DELETE CASCADE,
        name         TEXT,
        chart        TEXT,
        stands_above REAL,
        line_at      REAL,
        line_word    TEXT    NOT NULL DEFAULT '',
        before       INTEGER NOT NULL DEFAULT 0,
        hide_empty   INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (dashboard, tile)
    ) WITHOUT ROWID;
    CREATE INDEX dashboard_tile_by_question ON dashboard_tile (question);
    CREATE TABLE dashboard_fills (
        dashboard INTEGER NOT NULL,
        tile      INTEGER NOT NULL,
        filter    TEXT    NOT NULL,
        blank     TEXT,
        PRIMARY KEY (dashboard, tile, filter),
        FOREIGN KEY (dashboard, tile)
            REFERENCES dashboard_tile (dashboard, tile) ON DELETE CASCADE
    ) WITHOUT ROWID;
    CREATE TABLE dashboard_value (
        dashboard INTEGER NOT NULL,
        tile      INTEGER NOT NULL,
        blank     TEXT    NOT NULL,
        position  INTEGER NOT NULL,
        value     TEXT    NOT NULL,
        PRIMARY KEY (dashboard, tile, blank, position),
        FOREIGN KEY (dashboard, tile)
            REFERENCES dashboard_tile (dashboard, tile) ON DELETE CASCADE
    ) WITHOUT ROWID;
    ",
    // Optimise: the changes a person set aside, and those they made with
    // what was expected of each. `server` is as for a health reading.
    "
    CREATE TABLE optimise_aside (
        server TEXT    NOT NULL,
        key    TEXT    NOT NULL,
        title  TEXT    NOT NULL,
        said   TEXT    NOT NULL,
        saves  REAL    NOT NULL,
        at     INTEGER NOT NULL,
        PRIMARY KEY (server, key)
    ) WITHOUT ROWID;
    CREATE TABLE optimise_made (
        id          INTEGER PRIMARY KEY,
        server      TEXT    NOT NULL,
        key         TEXT    NOT NULL,
        title       TEXT    NOT NULL,
        at          INTEGER NOT NULL,
        query       INTEGER,
        before_ms   REAL    NOT NULL,
        expected_ms REAL    NOT NULL,
        calls_a_day REAL    NOT NULL,
        undo        TEXT
    );
    CREATE INDEX optimise_made_server ON optimise_made (server, at);
    ",
    // 21: a turn's query as it ran, so an answer can be read again in a
    // conversation opened later, and what a question was about.
    "
    ALTER TABLE thread_turn ADD COLUMN sql TEXT;
    ALTER TABLE thread_turn ADD COLUMN name TEXT;
    ALTER TABLE thread_turn ADD COLUMN whose TEXT;
    ALTER TABLE thread_turn ADD COLUMN read_at INTEGER;
    CREATE TABLE thread_about (
        turn     INTEGER PRIMARY KEY REFERENCES thread_turn (id) ON DELETE CASCADE,
        name     TEXT    NOT NULL,
        sql      TEXT    NOT NULL,
        question INTEGER,
        board    INTEGER,
        tile     INTEGER,
        board_name TEXT,
        since    TEXT
    );
    ",
    // When a person last opened a question or a dashboard. A question's
    // `ran_at` also moves when a dashboard reads it.
    "
    ALTER TABLE question ADD COLUMN opened_at INTEGER;
    ALTER TABLE dashboard ADD COLUMN opened_at INTEGER;
    ",
    // Views are in a cached catalog too: 1 is one, 2 one that is kept.
    "
    ALTER TABLE ctx_table ADD COLUMN kind INTEGER NOT NULL DEFAULT 0;
    ",
    // A dashboard's filter goes to a column as well as to a blank: `blank`
    // is then its schema.table.column.
    "
    ALTER TABLE dashboard_fills ADD COLUMN onto TEXT NOT NULL DEFAULT 'blank';
    ",
    // A dashboard's pages, and the one each tile is on: 0 where the
    // dashboard has none.
    "
    CREATE TABLE dashboard_tab (
        dashboard INTEGER NOT NULL REFERENCES dashboard (id) ON DELETE CASCADE,
        tab       INTEGER NOT NULL,
        position  INTEGER NOT NULL,
        name      TEXT    NOT NULL,
        PRIMARY KEY (dashboard, tab)
    );
    ALTER TABLE dashboard_tile ADD COLUMN tab INTEGER NOT NULL DEFAULT 0;
    ",
    // Where a lake is, besides what every connection has: what lists its
    // tables, and the store its files are in. No secret is here.
    "
    CREATE TABLE lake (
        connection INTEGER PRIMARY KEY REFERENCES saved_connection (id) ON DELETE CASCADE,
        catalog    TEXT    NOT NULL,
        path       TEXT,
        schema     TEXT,
        store      TEXT,
        key_id     TEXT,
        region     TEXT,
        endpoint   TEXT
    );
    ",
    // How a pivot table is turned, as `sequelizer-engine`'s `Turn` writes it.
    "
    ALTER TABLE question ADD COLUMN turn TEXT NOT NULL DEFAULT '';
    ALTER TABLE dashboard_tile ADD COLUMN turn TEXT NOT NULL DEFAULT '';
    ",
    // What happened on a day, marked on a database's charts over time.
    "
    CREATE TABLE event (
        id         INTEGER PRIMARY KEY,
        connection TEXT NOT NULL,
        database   TEXT NOT NULL,
        starts     TEXT NOT NULL,
        ends       TEXT NOT NULL,
        words      TEXT NOT NULL
    );
    CREATE INDEX event_by_place ON event (connection, database, starts);
    ",
    // What a dashboard's filters hold, kept under a name.
    "
    CREATE TABLE dashboard_view (
        dashboard INTEGER NOT NULL REFERENCES dashboard (id) ON DELETE CASCADE,
        name      TEXT    NOT NULL,
        holds     TEXT    NOT NULL,
        PRIMARY KEY (dashboard, name)
    );
    ",
    // A question asked on the side of its conversation.
    "
    ALTER TABLE thread_turn ADD COLUMN aside INTEGER NOT NULL DEFAULT 0;
    ",
    // The database's file, for an engine that keeps one in a file.
    "
    ALTER TABLE saved_connection ADD COLUMN file TEXT;
    ",
    // How the files of a lake, or of a DuckDB database, are reached: apart
    // from the lake, as both have them. No secret is here.
    "
    CREATE TABLE store_keys (
        connection     INTEGER PRIMARY KEY REFERENCES saved_connection (id) ON DELETE CASCADE,
        store          TEXT    NOT NULL,
        way            TEXT    NOT NULL,
        key_id         TEXT    NOT NULL,
        region         TEXT,
        endpoint       TEXT,
        role           TEXT,
        external_id    TEXT,
        tenant         TEXT,
        kms_key        TEXT,
        project        TEXT,
        bucket_in_host INTEGER NOT NULL DEFAULT 0,
        requester_pays INTEGER NOT NULL DEFAULT 0,
        unchecked      INTEGER NOT NULL DEFAULT 0
    );
    INSERT INTO store_keys (connection, store, way, key_id, region, endpoint)
        SELECT connection, store, 'key', coalesce(key_id, ''), region, endpoint
        FROM lake WHERE store IS NOT NULL;
    ALTER TABLE lake DROP COLUMN store;
    ALTER TABLE lake DROP COLUMN key_id;
    ALTER TABLE lake DROP COLUMN region;
    ALTER TABLE lake DROP COLUMN endpoint;
    ",
    // What a query without a name is called by the tables it read.
    "
    ALTER TABLE open_tab ADD COLUMN reads TEXT;
    ",
    // The file a query tab is, and what tells whether it was changed since
    // it was kept, there or in the Saved list.
    "
    ALTER TABLE open_tab ADD COLUMN file TEXT;
    ALTER TABLE open_tab ADD COLUMN mark INTEGER;
    ",
    // The bastion a bastion is reached through: `user@host:port`.
    "
    ALTER TABLE saved_connection ADD COLUMN ssh_jump TEXT;
    ",
    // A proxy, or a program that opens a port, where there is no bastion:
    // as `Way::key` says it.
    "
    ALTER TABLE saved_connection ADD COLUMN way TEXT;
    ",
    // The audit log takes every section's entries: it knew two of them and
    // refused the others. And an id once given is never given again, so a
    // new connection or database can't come into what a forgotten one left.
    "
    CREATE TABLE audit_all (
        id          INTEGER PRIMARY KEY,
        at          INTEGER NOT NULL DEFAULT (unixepoch()),
        connection  TEXT    NOT NULL,
        database    TEXT    NOT NULL,
        actor       TEXT    NOT NULL CHECK (actor IN ('person', 'ai')),
        surface     TEXT    NOT NULL,
        sql         TEXT    NOT NULL,
        question    TEXT,
        approved_by TEXT,
        outcome     TEXT    NOT NULL
    );
    INSERT INTO audit_all SELECT id, at, connection, database, actor, surface, sql, question,
                                 approved_by, outcome FROM audit;
    DROP TABLE audit;
    ALTER TABLE audit_all RENAME TO audit;
    CREATE INDEX audit_newest ON audit (connection, database, at DESC);
    CREATE TRIGGER audit_no_update BEFORE UPDATE ON audit BEGIN
        SELECT RAISE(ABORT, 'the audit log is append-only');
    END;
    CREATE TRIGGER audit_no_delete BEFORE DELETE ON audit BEGIN
        SELECT RAISE(ABORT, 'the audit log is append-only');
    END;

    CREATE TABLE last_id (of TEXT PRIMARY KEY, id INTEGER NOT NULL) WITHOUT ROWID;
    INSERT INTO last_id SELECT 'saved_connection', ifnull(max(id), 0) FROM saved_connection;
    INSERT INTO last_id SELECT 'database_group', ifnull(max(id), 0) FROM (
        SELECT id FROM database_group
        UNION ALL SELECT CAST(substr(connection, 10) AS INTEGER) FROM (
            SELECT connection FROM knowledge UNION SELECT connection FROM question
            UNION SELECT connection FROM dashboard UNION SELECT connection FROM event
        ) WHERE connection LIKE 'database:%'
    );
    CREATE TRIGGER saved_connection_id AFTER INSERT ON saved_connection BEGIN
        UPDATE last_id SET id = max(id, new.id) WHERE of = 'saved_connection';
    END;
    CREATE TRIGGER database_group_id AFTER INSERT ON database_group BEGIN
        UPDATE last_id SET id = max(id, new.id) WHERE of = 'database_group';
    END;
    ",
    // An answer's rows stay with its conversation, and the chart asked for.
    "
    ALTER TABLE thread_turn ADD COLUMN chart TEXT;
    CREATE TABLE thread_rows (
        turn     INTEGER PRIMARY KEY REFERENCES thread_turn (id) ON DELETE CASCADE,
        columns  BLOB    NOT NULL,
        cells    BLOB    NOT NULL,
        withheld BLOB    NOT NULL,
        before   BLOB    NOT NULL,
        more     INTEGER NOT NULL,
        by_you   INTEGER NOT NULL,
        ms       INTEGER NOT NULL,
        moved_on INTEGER NOT NULL
    );
    ",
    // Of what a request was told, what the provider still had from the one
    // before.
    "ALTER TABLE ai_use ADD COLUMN tokens_cached INTEGER;",
    // What other AI apps are shown of a connection (nothing, where there is
    // none), and which of them wrote a statement in the audit log.
    "
    ALTER TABLE connection_ai ADD COLUMN shared TEXT;
    ALTER TABLE audit ADD COLUMN app TEXT;
    CREATE INDEX audit_outside ON audit (at DESC, id DESC) WHERE app IS NOT NULL;
    ",
];

/// Brings `db` up to the newest schema this build knows. A file with
/// anything in it is copied beside itself first ([`copy_before`]). Each step
/// is one transaction: a failure leaves the file at the last version that
/// finished. Two copies of the app may start at once after an upgrade: each
/// step holds the file while it looks at how far it has come.
pub fn migrate(db: &mut Connection) -> Result<()> {
    let known = i64::try_from(MIGRATIONS.len())
        .map_err(|_| Error::Unreadable("too many migrations".into()))?;
    let found: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if found > known {
        return Err(Error::TooNew { found, known });
    }
    if found > 0 && found < known {
        copy_before(db, found)?;
    }
    MIGRATIONS
        .iter()
        .zip(1_i64..)
        .filter(|&(_, version)| version > found)
        .try_for_each(|(sql, version)| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let now: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
            if now >= version {
                // Another copy of the app did this one meanwhile.
                return Ok(());
            }
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", version)?;
            tx.commit()?;
            Ok(())
        })
}

/// Copies the file as it is to `<file>.before-upgrade`, in place of the copy
/// from the upgrade before, so there is a way back from a step gone wrong or
/// to the build before. Written whole under another name first. A store in
/// memory has no file and no copy.
fn copy_before(db: &Connection, version: i64) -> Result<()> {
    let Some(path) = db.path().filter(|path| !path.is_empty()) else {
        return Ok(());
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    // The clock ticks in microseconds, so the thread tells apart two copies made in one tick.
    let making = format!(
        "{path}.upgrade-{version}-{}-{:?}-{now}",
        std::process::id(),
        std::thread::current().id()
    );
    // Made first, empty, so it is never anyone else's to read.
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
        .open(&making)
        .map_err(|error| Error::Copy(error.to_string().into()))?;
    db.execute("VACUUM INTO ?1", [&making])?;
    std::fs::rename(&making, format!("{path}.before-upgrade"))
        .map_err(|error| Error::Copy(error.to_string().into()))
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::{MIGRATIONS, copy_before, migrate};

    #[test]
    fn copies_made_at_the_same_moment_never_share_a_name() {
        let folder = std::env::temp_dir().join(format!("sequelizer-copies-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("store.db");
        let db = Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE kept (it)").unwrap();
        let together = std::sync::Barrier::new(8);
        let made: Vec<_> = std::thread::scope(|scope| {
            let racing: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        let db = Connection::open(&path).unwrap();
                        (0..10)
                            .map(|_| {
                                together.wait();
                                copy_before(&db, 1).map_err(|error| error.to_string())
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            racing
                .into_iter()
                .flat_map(|one| one.join().unwrap())
                .collect()
        });
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(made, vec![Ok(()); 80]);
    }

    #[test]
    fn a_file_is_copied_before_it_is_upgraded_and_only_then() {
        let folder = std::env::temp_dir().join(format!("sequelizer-schema-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("store.db");
        let copy = folder.join("store.db.before-upgrade");
        let last = MIGRATIONS.len() - 1;
        let mut db = Connection::open(&path).unwrap();
        for step in &MIGRATIONS[..last] {
            db.execute_batch(step).unwrap();
        }
        db.pragma_update(None, "user_version", i64::try_from(last).unwrap())
            .unwrap();
        db.execute_batch(
            "INSERT INTO history (connection, database, sql, actor, duration_ms, ran_at)
             VALUES ('c', 'd', 'select 1', 'person', 1, 1)",
        )
        .unwrap();
        // Another copy of the app upgrades it at the same moment.
        let mut other = Connection::open(&path).unwrap();
        other
            .busy_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        db.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
        let racing = std::thread::spawn(move || migrate(&mut other));
        migrate(&mut db).unwrap();
        racing.join().unwrap().unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let rights = std::fs::metadata(&copy).unwrap().permissions().mode();
            assert_eq!(rights & 0o777, 0o600, "what was run is nobody else's");
        }
        let before = Connection::open(&copy).unwrap();
        let (version, kept): (i64, i64) = before
            .query_row(
                "SELECT (SELECT user_version FROM pragma_user_version), (SELECT count(*) FROM history)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(version >= i64::try_from(last).unwrap());
        assert_eq!(kept, 1);
        std::fs::remove_file(&copy).unwrap();
        // Up to date already: nothing to copy.
        migrate(&mut db).unwrap();
        assert!(!copy.exists());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn notes_become_each_tables_first_knowledge_in_order() {
        let mut db = Connection::open_in_memory().unwrap();
        for (at, step) in MIGRATIONS.iter().take(13).enumerate() {
            db.execute_batch(step).unwrap();
            db.pragma_update(None, "user_version", i64::try_from(at + 1).unwrap())
                .unwrap();
        }
        db.execute_batch(
            "INSERT INTO memory (connection, database, schema, tbl, note, created_at) VALUES
                 ('c', 'd', 'public', 'orders', 'amounts are in cents', 10),
                 ('c', 'd', 'hr', 'staff', 'salaries are yearly', 11),
                 ('c', 'd', 'public', 'orders', 'customers 1-50 are tests', 12);",
        )
        .unwrap();

        migrate(&mut db).unwrap();

        let texts: Vec<(String, String, i64)> = db
            .prepare("SELECT tbl, text, at FROM knowledge ORDER BY tbl")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            texts,
            [
                (
                    "orders".into(),
                    "## Watch out for\n- amounts are in cents\n- customers 1-50 are tests".into(),
                    12
                ),
                (
                    "staff".into(),
                    "## Watch out for\n- salaries are yearly".into(),
                    11
                ),
            ]
        );
        let memory: i64 = db
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name = 'memory'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(memory, 0);
    }

    #[test]
    fn each_saved_connection_lands_in_its_environment_and_an_unknown_one_in_production() {
        let mut db = Connection::open_in_memory().unwrap();
        for (at, step) in MIGRATIONS.iter().take(14).enumerate() {
            db.execute_batch(step).unwrap();
            db.pragma_update(None, "user_version", i64::try_from(at + 1).unwrap())
                .unwrap();
        }
        db.execute_batch(
            "INSERT INTO saved_connection
                 (name, engine, host, port, database, login, tls, environment, ai_access, created_at)
             VALUES ('a', 'postgres', 'h', 5432, 'd', 'u', 'verify', 'staging', 'read', 1),
                    ('b', 'postgres', 'h', 5432, 'd', 'u', 'verify', 'local', 'read', 1),
                    ('c', 'postgres', 'h', 5432, 'd', 'u', 'verify', 'qa', 'read', 1);",
        )
        .unwrap();

        migrate(&mut db).unwrap();

        let placed: Vec<(String, String)> = db
            .prepare(
                "SELECT c.name, e.name FROM saved_connection c
                 JOIN environment e ON e.id = c.environment_id ORDER BY c.name",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            placed,
            [
                ("a".into(), "staging".into()),
                ("b".into(), "local".into()),
                ("c".into(), "production".into()),
            ]
        );
    }

    #[test]
    fn each_connection_saved_before_groups_stands_alone_named_after_its_database() {
        let mut db = Connection::open_in_memory().unwrap();
        for (at, step) in MIGRATIONS.iter().take(15).enumerate() {
            db.execute_batch(step).unwrap();
            db.pragma_update(None, "user_version", i64::try_from(at + 1).unwrap())
                .unwrap();
        }
        db.execute_batch(
            "INSERT INTO saved_connection
                 (name, engine, host, port, database, login, tls, environment_id, ai_access, created_at)
             VALUES ('prod-orders', 'postgres', 'h', 5432, 'orders', 'u', 'verify', 4, 'suggest', 1),
                    ('staging-orders', 'postgres', 'h', 5432, 'orders', 'u', 'verify', 3, 'read', 1);",
        )
        .unwrap();

        migrate(&mut db).unwrap();

        let groups: Vec<(String, String, bool)> = db
            .prepare(
                "SELECT c.name, g.name, c.replica FROM saved_connection c
                 JOIN database_group g ON g.id = c.group_id ORDER BY c.name",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            groups,
            [
                ("prod-orders".into(), "orders".into(), false),
                ("staging-orders".into(), "orders".into(), false),
            ]
        );
        let apart: i64 = db
            .query_row(
                "SELECT count(DISTINCT group_id) FROM saved_connection",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(apart, 2, "never joined by their names alone");
    }

    #[test]
    fn a_saved_connections_knowledge_becomes_its_databases_and_others_stay() {
        let mut db = Connection::open_in_memory().unwrap();
        for (at, step) in MIGRATIONS.iter().take(17).enumerate() {
            db.execute_batch(step).unwrap();
            db.pragma_update(None, "user_version", i64::try_from(at + 1).unwrap())
                .unwrap();
        }
        db.execute_batch(
            "INSERT INTO database_group (id, name, created_at) VALUES (7, 'orders', 1);
             INSERT INTO saved_connection
                 (name, engine, host, port, database, login, tls, environment_id, ai_access,
                  created_at, group_id)
             VALUES ('prod-orders', 'postgres', 'h', 5432, 'orders', 'u', 'verify', 4, 'suggest', 1, 7);
             INSERT INTO knowledge (connection, database, schema, tbl, text, by_ai, what, at) VALUES
                 ('prod-orders', 'orders', 'public', 'orders', 'cents', 0, 'w', 1),
                 ('prod-orders', 'other_db', 'public', 'orders', 'elsewhere', 0, 'w', 1),
                 ('dev/x', 'orders', 'public', 'orders', 'unsaved', 0, 'w', 1);",
        )
        .unwrap();

        migrate(&mut db).unwrap();

        let keys: Vec<(String, String, String)> = db
            .prepare("SELECT connection, database, text FROM knowledge ORDER BY text")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            keys,
            [
                ("database:7".into(), String::new(), "cents".into()),
                ("prod-orders".into(), "other_db".into(), "elsewhere".into()),
                ("dev/x".into(), "orders".into(), "unsaved".into()),
            ]
        );
    }

    #[test]
    fn one_login_per_connection_keeps_each_connections_privacy() {
        let mut db = Connection::open_in_memory().unwrap();
        // Just before one login per connection: the step that drops the
        // Admin login, found by what it does so later steps don't move it.
        let before = MIGRATIONS
            .iter()
            .position(|step| step.contains("DROP TABLE connection_admin"))
            .unwrap();
        for step in &MIGRATIONS[..before] {
            db.execute_batch(step).unwrap();
        }
        db.pragma_update(None, "user_version", i64::try_from(before).unwrap())
            .unwrap();
        db.execute_batch(
            "INSERT INTO saved_connection (id, name, engine, host, port, database, login, tls, environment_id, ai_access, created_at)
               VALUES (1, 'prod', 'postgres', 'h', 5432, 'd', 'srini', 'off', 4, 'suggest', 0);
             INSERT INTO connection_ai (connection, query_text, sample_rows, personal, login, login_schemas, login_checked_at)
               VALUES (1, 1, 5, 'redacted', 'sequelizer_ai', 'public', 0);
             INSERT INTO connection_admin (connection, login) VALUES (1, 'orders_dba');",
        )
        .unwrap();

        migrate(&mut db).unwrap();

        let kept: (bool, i64, String) = db
            .query_row(
                "SELECT * FROM connection_ai WHERE connection = 1",
                [],
                |r| Ok((r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(kept, (true, 5, "redacted".into()));
        let count = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(
            count("SELECT count(*) FROM pragma_table_info('connection_ai')"),
            8,
            "privacy is left, and the scope, asking, off and shared added after"
        );
        assert_eq!(
            count("SELECT count(*) FROM sqlite_master WHERE name = 'connection_admin'"),
            0
        );
    }

    #[test]
    fn a_lakes_key_becomes_its_connections_own() {
        let mut db = Connection::open_in_memory().unwrap();
        let before = MIGRATIONS
            .iter()
            .position(|step| step.contains("CREATE TABLE store_keys"))
            .unwrap();
        for step in &MIGRATIONS[..before] {
            db.execute_batch(step).unwrap();
        }
        db.pragma_update(None, "user_version", i64::try_from(before).unwrap())
            .unwrap();
        db.execute_batch(
            "INSERT INTO database_group (id, name, created_at) VALUES (90, 'shop', 0);
             INSERT INTO saved_connection (id, name, engine, host, port, database, login, tls, environment_id, ai_access, group_id, created_at)
               VALUES (1, 'a', 'ducklake', 'h', 5432, 'd', 'u', 'off', 4, 'suggest', 90, 0),
                      (2, 'b', 'ducklake', '', 0, 'd', '', 'off', 4, 'suggest', 90, 0);
             INSERT INTO lake (connection, catalog, path, schema, store, key_id, region, endpoint)
               VALUES (1, 'postgres', NULL, 'lake', 's3', 'AKIA', 'eu-west-1', 'http://h:9'),
                      (2, 'duckdb', '/a.ducklake', NULL, NULL, NULL, NULL, NULL);",
        )
        .unwrap();

        migrate(&mut db).unwrap();

        let keys = crate::lake::all_keys(&db).unwrap();
        assert_eq!(keys.len(), 1);
        assert_eq!(&*keys[&1].id, "AKIA");
        assert_eq!(keys[&1].region.as_deref(), Some("eu-west-1"));
        assert_eq!(keys[&1].endpoint.as_deref(), Some("http://h:9"));
        assert_eq!(crate::lake::all(&db).unwrap().len(), 2);
    }

    #[test]
    fn version_two_drops_the_old_catalog_cache_and_keeps_everything_else() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch(MIGRATIONS[0]).unwrap();
        db.pragma_update(None, "user_version", 1).unwrap();
        db.execute_batch(
            "INSERT INTO history (connection, database, sql, actor, duration_ms) VALUES ('c', 'd', 'SELECT 1', 'person', 1);
             INSERT INTO ctx_meta (connection, database, fingerprint) VALUES ('c', 'd', 'old');
             INSERT INTO ctx_table (connection, database, schema, tbl, uses) VALUES ('c', 'd', 'public', 't', 0);",
        )
        .unwrap();

        migrate(&mut db).unwrap();

        let count = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(count("SELECT count(*) FROM history"), 1);
        // A fingerprint left behind would vouch for an empty catalog.
        assert_eq!(count("SELECT count(*) FROM ctx_meta"), 0);
        assert_eq!(count("SELECT count(*) FROM ctx_table"), 0);
        assert_eq!(
            count("SELECT count(*) FROM pragma_table_info('ctx_table') WHERE name = 'qualifier'"),
            1
        );
        // Brought all the way up, past 2 to the newest.
        assert_eq!(
            count("PRAGMA user_version"),
            i64::try_from(MIGRATIONS.len()).unwrap()
        );
    }
}
