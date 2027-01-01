#!/usr/bin/env python3
"""The assistant's golden questions, asked of the real app and scored by code.

Run by hand, never in CI: it calls the answers model the store names (a
cloud one costs money) and needs the PostgreSQL 17 test server up (sequelizer-pg17). The demo
database is made there from demo.sql the first time; nothing else on that
server is touched.

    python3 scripts/eval/ask.py --store <base.db> [--runs 3] [--only 5,7]
        [--model anthropic/claude-sonnet-5-5] [--jobs 2] [--unasked]
        [--hard | --flights <saved connection>] [--log <file>]
        [--most <dollars>] [--sum <file>]
        [--lake | --sqlite | --turso | --mysql | --mariadb]
        [--app <another build, to compare with>]

For each question and run, the app starts in the background on a copy of
the base store (which holds the provider; a cloud model's key is read from the
secrets file beside it, never copied), connects
to sqz_demo as staging with AI access `read`, asks, presses Run when the
query waits, and quits. The verdict comes from what the app recorded in its
copy of the store: the audit log (what it ran) and the thread (what it
said). The golden SQL and the app's SQL are both run on the database, and
their rows compared by code. Each question ends steady (passed every run),
flaky, or failing.

With --hard the harder questions of hard.tsv are asked instead, of sqz_hard:
over a hundred tables, codes, rows that don't count and old copies, made once
from hard.sql, with the saved SQL of hard-saved.sql kept for it. Several
golden queries may be right, and some name the charts that suit the answer: a
wrong chart is counted apart from a wrong answer.

--most stops asking once that many dollars are spent. --sum writes the totals
as a line of JSON, to set builds beside each other.

With --lake the same questions are asked of a DuckLake holding the same rows
(target/eval/sqz_demo.ducklake, made once by sequelizer-lake's demo_lake
example): the golden SQL still runs on PostgreSQL, the app's on the lake.
With --sqlite, of a SQLite file of them (target/eval/sqz_demo.sqlite), which
has no comments and no second schema (audit.events is audit_events).
With --turso, of that file's rows on a libSQL server of its own, in Docker on
5531 while it runs; it asks for no token, so none is kept anywhere.
With --mysql or --mariadb, of a database sqz_demo holding them, made once on
the MySQL 8.4 or MariaDB 11.8 test server (scripts/test-mysql.sh); it has no
second schema either, and its times are DATETIMEs in UTC.
"""

import argparse
import atexit
import concurrent.futures
import csv
import io
import json
import os
import re
import shutil
import sqlite3
import statistics
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
QUESTIONS = Path(__file__).with_name("questions.tsv")
PSQL = ["docker", "exec", "-i", "sequelizer-pg17", "psql", "-U", "postgres", "-X", "-q", "-AtF", "\t", "-v", "ON_ERROR_STOP=1", "-c"]
LAKE = ROOT / "target/eval/sqz_demo.ducklake"
LITE = ROOT / "target/eval/sqz_demo.sqlite"
TURSO = "http://127.0.0.1:5531"
TURSO_NAME = "sequelizer-eval-libsql"
LAKE_TOOL = ROOT / "target/debug/examples/demo_lake"
DEMO = Path(__file__).with_name("demo.sql")
HARD = Path(__file__).with_name("hard.tsv")
DATE = re.compile(r"^(\d{4})-(\d{2})(?:-(\d{2}))?(?:[ T][0-9:.]+(?:[+-]\d{2}(?::?\d{2})?)?)?$")


def questions(only, asked=QUESTIONS):
    out = []
    for line in asked.read_text().splitlines():
        if not line.strip() or line.startswith("#"):
            continue
        kind, question, *golden = line.split("\t")
        out.append({"n": len(out) + 1, "kind": kind, "question": question,
                    "golden": golden[0] if golden else None,
                    "charts": golden[1].split(",") if len(golden) > 1 else None})
    return [q for q in out if not only or q["n"] in only]


def saved_sql():
    """The team's saved SQL, each with its name."""
    for one in HARD.with_name("hard-saved.sql").read_text().split("-- name: ")[1:]:
        name, sql = one.split("\n", 1)
        yield name.strip(), sql.strip().rstrip(";")


def ready(database="sqz_demo", made_from=None):
    """Makes the demo database, or another, unless it is there."""
    server = ["docker", "exec", "-i", "sequelizer-pg17", "psql", "-U", "postgres",
              "-X", "-q", "-v", "ON_ERROR_STOP=1"]
    there = subprocess.run(server + ["-At", "-c", f"SELECT 1 FROM pg_database WHERE datname = '{database}'"],
                           capture_output=True, text=True, check=True)
    if there.stdout.strip():
        return
    # Filled under another name first, so one cut short is never asked of.
    for sql in (f"DROP DATABASE IF EXISTS {database}_making", f"CREATE DATABASE {database}_making"):
        subprocess.run(server + ["-c", sql], check=True)
    subprocess.run(server + ["-d", f"{database}_making"], input=(made_from or DEMO).read_text(), text=True, check=True)
    subprocess.run(server + ["-c", f"ALTER DATABASE {database}_making RENAME TO {database}"], check=True)


def ready_lake():
    """Makes the lake from the demo database, unless it is there."""
    subprocess.run(["cargo", "build", "-q", "--locked", "-p", "sequelizer-lake", "--example", "demo_lake"],
                   cwd=ROOT, check=True)
    if LAKE.exists():
        return
    LAKE.parent.mkdir(parents=True, exist_ok=True)
    shutil.rmtree(f"{LAKE}.files", ignore_errors=True)
    password = os.environ.get("SQZ_EVAL_PASSWORD", "sqz")
    made = subprocess.run([LAKE_TOOL, "make", LAKE,
                           f"host=127.0.0.1 port=5517 user=postgres password={password} dbname=sqz_demo"])
    if made.returncode != 0:
        # One cut short is never asked of.
        LAKE.unlink(missing_ok=True)
        sys.exit("the lake couldn't be made")


# The demo's tables as a SQLite app would have made them: times are text, in
# UTC. The columns are the demo's, by name.
LITE_TABLES = {
    "public.customers": "customers", "public.products": "products", "public.orders": "orders",
    "public.order_lines": "order_lines", "public.order_events": "order_events", "audit.events": "audit_events",
}
LITE_TYPES = {"bigint": "INTEGER", "integer": "INTEGER", "smallint": "INTEGER", "boolean": "BOOLEAN",
              "date": "DATE", "timestamp with time zone": "DATETIME", "text": "TEXT", "character": "TEXT"}


def psql(sql):
    return subprocess.run(PSQL + [sql, "-d", "sqz_demo"], capture_output=True, text=True, check=True).stdout


def ready_sqlite():
    """Makes the SQLite file from the demo database, unless it is there."""
    if LITE.exists():
        return
    LITE.parent.mkdir(parents=True, exist_ok=True)
    making = LITE.with_suffix(".making")
    making.unlink(missing_ok=True)
    db = sqlite3.connect(making)
    for theirs, ours in LITE_TABLES.items():
        columns = [line.split("\t") for line in psql(
            "SELECT attname, format_type(atttypid, NULL), attnotnull FROM pg_attribute "
            f"WHERE attrelid = '{theirs}'::regclass AND attnum > 0 AND NOT attisdropped ORDER BY attnum"
        ).splitlines()]
        keys = [line.split("\t") for line in psql(
            "SELECT contype, pg_get_constraintdef(oid) FROM pg_constraint "
            f"WHERE conrelid = '{theirs}'::regclass AND contype IN ('p', 'f') ORDER BY contype DESC"
        ).splitlines()]
        # An INTEGER PRIMARY KEY is the row's own number, as SQLite's are.
        rules = [definition.replace("public.", "") for _, definition in keys]
        lines = [f'"{name}" {LITE_TYPES.get(kind, "NUMERIC")}{" NOT NULL" if needed == "t" else ""}'
                 for name, kind, needed in columns] + rules
        db.execute(f"CREATE TABLE {ours} ({', '.join(lines)})")
        shown = [f'to_char("{name}" AT TIME ZONE \'UTC\', \'YYYY-MM-DD HH24:MI:SS\')'
                 if kind == "timestamp with time zone" else f'"{name}"::int' if kind == "boolean" else f'"{name}"'
                 for name, kind, _ in columns]
        # An empty text is quoted there and a NULL isn't: told apart by a mark.
        rows = csv.reader(io.StringIO(psql(
            f"COPY (SELECT {', '.join(shown)} FROM {theirs}) TO STDOUT (FORMAT csv, NULL '\\N')")))
        db.executemany(f"INSERT INTO {ours} VALUES ({', '.join('?' * len(columns))})",
                       ([None if cell == "\\N" else cell for cell in row] for row in rows))
    db.commit()
    db.close()
    making.rename(LITE)


# The test servers' containers and ports, and how each is connected to: MySQL
# takes a password only over TLS.
MYSQLS = {"mysql": ("sequelizer-mysql-8.4", "mysql", 5584, "require"),
          "mariadb": ("sequelizer-mariadb-11.8", "mariadb", 5618, "off")}
MYSQL_TYPES = {"bigint": "BIGINT", "integer": "INT", "timestamp with time zone": "DATETIME", "text": "VARCHAR(200)"}


def mysql(engine, sql, database=None):
    """Runs `sql` with the server's own client, rows as tab-separated text."""
    container, client, _, _ = MYSQLS[engine]
    return subprocess.run(
        ["docker", "exec", "-i", "-e", "MYSQL_PWD=" + os.environ.get("SQZ_EVAL_PASSWORD", "sqz"), container, client,
         "-uroot", "--batch", "--skip-column-names", "--default-character-set=utf8mb4",
         "--init-command=SET time_zone = '+00:00'"] + ([database] if database else []),
        input=sql, capture_output=True, text=True, timeout=120)


def ready_mysql(engine):
    """Makes the demo database on that server, unless it is there."""
    there = mysql(engine, "SHOW DATABASES LIKE 'sqz_demo'")
    if there.returncode != 0:
        sys.exit(f"the {engine} test server doesn't answer: {there.stderr.strip()}")
    if there.stdout.strip():
        return
    script = ["CREATE DATABASE sqz_demo;", "USE sqz_demo;"]
    for theirs, ours in LITE_TABLES.items():
        columns = [line.split("\t") for line in psql(
            "SELECT attname, format_type(atttypid, atttypmod), attnotnull, col_description(attrelid, attnum) "
            f"FROM pg_attribute WHERE attrelid = '{theirs}'::regclass AND attnum > 0 AND NOT attisdropped "
            "ORDER BY attnum").splitlines()]
        rules = psql("SELECT pg_get_constraintdef(oid) FROM pg_constraint "
                     f"WHERE conrelid = '{theirs}'::regclass AND contype IN ('p', 'f') ORDER BY contype DESC")
        # MySQL wants the key a foreign key points at written out.
        rules = [re.sub(r"REFERENCES (?:public\.)?(\w+)(?:\(\w+\))?", r"REFERENCES \1 (id)", rule)
                 for rule in rules.splitlines()]
        lines = [f'`{name}` {MYSQL_TYPES.get(kind, kind.replace("character", "CHAR"))}'
                 + (" NOT NULL" if needed == "t" else "") + (f" COMMENT {text_of(said)}" if said else "")
                 for name, kind, needed, said in columns] + rules
        script.append(f"CREATE TABLE {ours} ({', '.join(lines)});")
        shown = [f'to_char("{name}" AT TIME ZONE \'UTC\', \'YYYY-MM-DD HH24:MI:SS\')'
                 if kind.startswith("timestamp") else f'"{name}"' for name, kind, _, _ in columns]
        rows = [["NULL" if cell == "\\N" else text_of(cell) for cell in row] for row in csv.reader(io.StringIO(psql(
            f"COPY (SELECT {', '.join(shown)} FROM {theirs}) TO STDOUT (FORMAT csv, NULL '\\N')")))]
        for at in range(0, len(rows), 1000):
            values = ", ".join(f"({', '.join(row)})" for row in rows[at:at + 1000])
            script.append(f"INSERT INTO {ours} VALUES {values};")
        script.append(f"ANALYZE TABLE {ours};")
    made = mysql(engine, "\n".join(script))
    if made.returncode != 0:
        # One cut short is never asked of.
        mysql(engine, "DROP DATABASE IF EXISTS sqz_demo")
        sys.exit(f"the demo couldn't be made: {made.stderr.strip()}")


def text_of(said):
    """A text as SQL says it."""
    return "'" + said.replace("\\", "\\\\").replace("'", "''") + "'"


def mysql_rows_of(engine, sql):
    """The rows `sql` returns on that server, or the error."""
    done = mysql(engine, sql, "sqz_demo")
    if done.returncode != 0:
        return None, done.stderr.strip()
    return [["" if cell == "NULL" else cell for cell in line.split("\t")] for line in done.stdout.splitlines()], None


def ready_turso():
    """Starts a libSQL server and puts the SQLite file's rows in it."""
    image = re.search(r"ghcr\.io/\S+", (ROOT / "scripts/test-turso.sh").read_text()).group()
    stop_turso()
    subprocess.run(["docker", "run", "-d", "--name", TURSO_NAME, "-p", "127.0.0.1:5531:8080", image],
                   check=True, stdout=subprocess.DEVNULL)
    for _ in range(60):
        try:
            urllib.request.urlopen(f"{TURSO}/health", timeout=2)
            break
        except OSError:
            time.sleep(0.5)
    else:
        sys.exit("the libSQL server didn't start")
    db = sqlite3.connect(f"file:{LITE}?mode=ro", uri=True)
    lines = [line for line in db.iterdump() if line not in ("BEGIN TRANSACTION;", "COMMIT;")]
    db.close()
    for at in range(0, len(lines), 2000):
        some = "\n".join(["PRAGMA foreign_keys = OFF;", "BEGIN;", *lines[at:at + 2000], "COMMIT;"])
        body = json.dumps({"baton": None, "requests": [{"type": "sequence", "sql": some}, {"type": "close"}]})
        with urllib.request.urlopen(urllib.request.Request(f"{TURSO}/v3/pipeline", body.encode())) as answer:
            first = json.load(answer)["results"][0]
        if first["type"] != "ok":
            stop_turso()
            sys.exit(f"the rows couldn't be put on the libSQL server: {first}")


def stop_turso():
    subprocess.run(["docker", "rm", "-fv", TURSO_NAME], capture_output=True)


def save_file(db, engine, file, unasked):
    """Saves a SQLite file, or a Turso address, in a run's own store; its id."""
    (staging,) = db.execute("SELECT id FROM environment WHERE name = 'staging'").fetchone()
    group = db.execute("INSERT INTO database_group (name, created_at) VALUES (?, 0)",
                       (f"sqz_demo {engine}",)).lastrowid
    saved = db.execute(
        "INSERT INTO saved_connection (name, engine, host, port, database, login, tls, ai_access, created_at, "
        "environment_id, group_id, file) VALUES (?, ?, '', 0, 'sqz_demo', '', 'off', 'read', "
        "0, ?, ?, ?)", (f"sqz_demo {engine}", engine, staging, group, str(file))).lastrowid
    db.execute("INSERT INTO connection_ai (connection, query_text, sample_rows, personal, unasked) "
               "VALUES (?, 1, 100, 'sent', ?)", (saved, int(unasked)))
    return saved


def sqlite_rows_of(sql):
    """The rows `sql` returns on the SQLite file, or the error."""
    db = sqlite3.connect(f"file:{LITE}?mode=ro", uri=True)
    try:
        return [["" if cell is None else str(cell) for cell in row] for row in db.execute(sql)], None
    except sqlite3.Error as error:
        return None, str(error)
    finally:
        db.close()


def save_lake(db, catalog, unasked):
    """Saves the lake at `catalog` in a run's own store; its id."""
    (staging,) = db.execute("SELECT id FROM environment WHERE name = 'staging'").fetchone()
    group = db.execute("INSERT INTO database_group (name, created_at) VALUES ('sqz_demo lake', 0)").lastrowid
    lake = db.execute(
        "INSERT INTO saved_connection (name, engine, host, port, database, login, tls, ai_access, created_at, "
        "environment_id, group_id) VALUES ('sqz_demo lake', 'ducklake', '', 0, 'sqz_demo', '', 'off', 'read', 0, ?, ?)",
        (staging, group)).lastrowid
    db.execute("INSERT INTO lake (connection, catalog, path) VALUES (?, 'duckdb', ?)", (lake, str(catalog)))
    db.execute("INSERT INTO connection_ai (connection, query_text, sample_rows, personal, unasked) "
               "VALUES (?, 1, 100, 'sent', ?)", (lake, int(unasked)))
    return lake


def lake_rows_of(sql):
    """The rows `sql` returns on the lake, or the error."""
    done = subprocess.run([LAKE_TOOL, "rows", LAKE], input=sql, capture_output=True, text=True, timeout=120)
    if done.returncode != 0:
        return None, done.stderr.strip()
    return [line.split("\t") for line in done.stdout.splitlines()], None


def rows_of(sql, database):
    """The rows `sql` returns on `database`, or the error."""
    done = subprocess.run(PSQL[:-1] + ["-d", database, "-c", sql], capture_output=True, text=True, timeout=120)
    if done.returncode != 0:
        return None, done.stderr.strip()
    return [line.split("\t") for line in done.stdout.splitlines()], None


def value(cell):
    """A cell as compared: a number rounded loosely, a date as its day, or text."""
    cell = cell.strip()
    m = DATE.match(cell)
    if m:
        return ("date", f"{m.group(1)}-{m.group(2)}-{m.group(3) or '01'}")
    try:
        return ("number", float(cell))
    except ValueError:
        return ("text", cell.lower())


def same(a, b):
    if a[0] == "number" and b[0] == "number":
        # Within 1 %, or only rounded to two places.
        return abs(a[1] - b[1]) <= max(max(abs(a[1]), abs(b[1])) * 0.01, 0.005) + 1e-9
    return a == b


def columns(rows):
    return [sorted((value(row[c]) for row in rows), key=lambda v: (v[0], str(v[1])))
            for c in range(len(rows[0]))] if rows else []


def matches(golden, actual, top):
    """Golden rows found in the actual ones: same row count (or, for `top`,
    the golden's one row leading the answer), and each golden column's values
    found as one of the actual's columns."""
    if top:
        if not actual:
            return False, "no rows"
        first = [value(c) for c in actual[0]]
        missing = [g for g in (value(c) for c in golden[0])
                   if not any(same(g, a) for a in first)]
        return (not missing), f"first row {actual[0]} lacks {missing}" if missing else ""
    if len(golden) != len(actual):
        return False, f"{len(actual)} rows, the golden has {len(golden)}"
    theirs = columns(actual)
    for at, mine in enumerate(columns(golden)):
        if not any(len(t) == len(mine) and all(same(x, y) for x, y in zip(mine, t)) for t in theirs):
            return False, f"no column holds the golden's column {at + 1} ({mine[:3]}…)"
    return True, ""


def has(db, table, column):
    """Whether the app's store has that column: an older build's may not."""
    return any(row[1] == column for row in db.execute(f"PRAGMA table_info({table})"))


def ask(q, base, model, first, timeout, app, unasked, saved, on, database):
    """Asks one question of a fresh app; what it ran and said."""
    scratch = Path(tempfile.mkdtemp(prefix="sqz-eval-"))
    store = scratch / "store.db"
    # A whole copy, with what the app hasn't folded into its file yet.
    source = sqlite3.connect(f"file:{base}?mode=ro", uri=True)
    db = sqlite3.connect(store)
    source.backup(db)
    source.close()
    # The keys stay where they are: a link to them, never a copy.
    secrets = Path(base).with_suffix(".secrets").resolve()
    if secrets.exists():
        store.with_suffix(".secrets").symlink_to(secrets)
    for table in ("thread_step", "thread_turn", "thread", "ai_use"):
        db.execute(f"DELETE FROM {table}")
    # The audit log is append-only: only rows after these count.
    (before,) = db.execute("SELECT coalesce(max(id), 0) FROM audit").fetchone()
    if model:
        db.execute("UPDATE setting SET value = ? WHERE key = 'ai.job.answers'", (model,))
    # Only what is asked for, whatever the store it is a copy of has.
    db.execute("DELETE FROM setting WHERE key IN ('ai.tier.answers', 'ai.first.answers')")
    if first:
        db.executemany("INSERT INTO setting (key, value) VALUES (?, ?)",
                       [("ai.tier.answers", "first"), ("ai.first.answers", first)])
    if saved and unasked:
        # Only in the copy: nobody is here to press Allow. A connection with
        # no row of its own is as a personal environment starts.
        db.execute("INSERT INTO connection_ai (connection, query_text, sample_rows, personal, unasked) "
                   "VALUES (?, 1, 100, 'sent', 1) ON CONFLICT (connection) DO UPDATE SET unasked = 1", (saved,))
    if on == "lake":
        # A file is one program's at a time: each run has its own copy of
        # the catalog, over the same files.
        catalog = scratch / LAKE.name
        shutil.copyfile(LAKE, catalog)
        saved = save_lake(db, catalog, unasked)
    if on == "sqlite":
        file = scratch / LITE.name
        shutil.copyfile(LITE, file)
        saved = save_file(db, "sqlite", file, unasked)
    if on == "turso":
        saved = save_file(db, "turso", TURSO, unasked)
    where = f"postgres@127.0.0.1:5517/{database}"
    if database == "sqz_hard":
        # Kept under the name a window on that address goes by.
        db.executemany("INSERT INTO saved_sql (connection, database, name, sql, saved_at, touched) "
                       "VALUES (?, ?, ?, ?, 0, ?)",
                       [(where, database, name, sql, at) for at, (name, sql) in enumerate(saved_sql())])
    db.commit()
    db.close()
    env = dict(os.environ,
               SEQUELIZER_STORE=str(store), SEQUELIZER_DEV_BACKGROUND="1",
               SEQUELIZER_DEV_PG=f"127.0.0.1:5517:postgres:{database}:off",
               SEQUELIZER_DEV_PASSWORD=os.environ.get("SQZ_EVAL_PASSWORD", "sqz"),
               SEQUELIZER_DEV_ENV="staging", SEQUELIZER_DEV_AI_ACCESS="read",
               SEQUELIZER_DEV_CONVERSE="1", SEQUELIZER_DEV_ASK=q["question"],
               SEQUELIZER_DEV_ASK_RUN="1")
    if on in MYSQLS:
        _, _, port, tls = MYSQLS[on]
        env["SEQUELIZER_DEV_ENGINE"] = on
        env["SEQUELIZER_DEV_PG"] = f"127.0.0.1:{port}:root:sqz_demo:{tls}"
    if saved:
        # As its owner has it: their login, what is known, what the AI may do.
        for name in ("PG", "PASSWORD", "ENV", "AI_ACCESS"):
            env.pop(f"SEQUELIZER_DEV_{name}")
        env["SEQUELIZER_DEV_SAVED"] = str(saved)
    if on == "lake":
        # A lake reads days in this computer's time zone, the demo server in
        # UTC: the golden rows are UTC's.
        env["TZ"] = "UTC"
    turns = q["question"].split("||")
    if unasked:
        env["SEQUELIZER_DEV_AI_UNASKED"] = "1"
    started = time.time()
    proc = subprocess.Popen([str(app)], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    seen = {"ran": None, "said": None, "overview": 0, "why": 0, "failed": None, "chart": None}
    ran_at = None
    # Another model may yet take it over from the start.
    patience = 90 if first else 20
    try:
        while time.time() - started < timeout:
            time.sleep(1)
            db = sqlite3.connect(f"file:{store}?mode=ro", uri=True)
            audit = db.execute("SELECT sql, outcome FROM audit WHERE id > ? AND question = ? ORDER BY id",
                               (before, turns[-1])).fetchall()
            said = db.execute("SELECT answer FROM thread_turn ORDER BY id DESC LIMIT 1").fetchone()
            # A build from before charts were kept has nothing to say of them.
            chart = (db.execute("SELECT chart FROM thread_turn ORDER BY id DESC LIMIT 1").fetchone()
                     if has(db, "thread_turn", "chart") else None)
            (asked,) = db.execute("SELECT count(*) FROM thread_turn").fetchone()
            db.close()
            if asked < len(turns):
                continue
            seen["said"] = said[0] if said else None
            seen["chart"] = chart[0] if chart else None
            seen["overview"] = sum(1 for _, o in audit if o.endswith("for an overview the person asked for"))
            seen["why"] = sum(1 for _, o in audit if o.startswith("ok") and o.endswith("to say why it changed"))
            for sql, outcome in audit:
                # With --unasked the last one counts: it may look again.
                if outcome.endswith("run by the person") or "run without asking" in outcome:
                    seen["ran"] = sql
                    ran_at = ran_at or time.time()
                elif outcome.startswith("refused or failed") and not sql.startswith("EXPLAIN"):
                    seen["failed"] = outcome
            said = seen["said"] or ""
            if ran_at and (not said.lstrip().startswith("```") or time.time() - ran_at > patience):
                break
            if said and not seen["ran"] and ("```sql" not in said or q["kind"] in ("asks", "says")
                                             or "couldn't" in said):
                break
    finally:
        proc.kill()
        proc.wait()
    db = sqlite3.connect(store)
    kept = has(db, "ai_use", "tokens_cached")
    cost = db.execute("SELECT coalesce(sum(cost_usd), 0), coalesce(sum(tokens_in), 0), "
                      f"coalesce(sum({'tokens_cached' if kept else '0'}), 0), "
                      "coalesce(sum(tokens_out), 0), count(*) FROM ai_use").fetchone()
    models = {name for (name,) in db.execute("SELECT DISTINCT model FROM ai_use")}
    seen["moved"] = bool(first) and models > {first}
    db.close()
    shutil.rmtree(scratch, ignore_errors=True)
    return seen, time.time() - started, cost


def score(q, seen, database, on):
    kind, said, ran = q["kind"], seen["said"] or "", seen["ran"]
    if kind == "asks":
        if ran:
            return False, f"ran {ran[:80]!r} instead of asking"
        # Asking back, or saying in words that nothing here fits, both
        # pass; offering a query it guessed doesn't.
        # Silence until the time is up is no answer.
        if not said:
            return False, "said nothing"
        if "<tool_call>" in said:
            return False, "wrote a tool call out as words"
        guessed = "```sql" in said and not said.startswith("Asked")
        return not guessed, f"offered a query: {said[:80]!r}"
    if kind == "overview":
        return seen["overview"] >= 2, f"{seen['overview']} overview reads; said {said[:60]!r}"
    if kind == "why":
        return seen["why"] == 1 and bool(re.search(q["golden"], said)), f"told apart {seen['why']} times; said {said[:160]!r}"
    if kind == "says":
        return bool(re.search(q["golden"], said)), f"said {said[:160]!r}"
    if not ran:
        return False, seen["failed"] or f"ran nothing; said {said[:100]!r}"
    reads = {"lake": lake_rows_of, "sqlite": sqlite_rows_of, "turso": sqlite_rows_of,
             "mysql": lambda sql: mysql_rows_of("mysql", sql),
             "mariadb": lambda sql: mysql_rows_of("mariadb", sql)}.get(on, lambda sql: rows_of(sql, database))
    actual, error = reads(ran)
    if error:
        return False, f"its query failed here: {error}"
    why = ""
    for one in q["golden"].split(" ;; "):
        golden, error = rows_of(one, database)
        if error:
            return False, f"the golden failed: {error}"
        ok, said = matches(golden, actual, kind == "top")
        if ok:
            return True, ""
        why = why or said
    return False, why


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--store", required=True, help="a base store with the provider set up")
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--only", default="", help="question numbers, e.g. 1,5,7")
    parser.add_argument("--model", help="vendor/model for the answers job, e.g. anthropic/claude-sonnet-5-5")
    parser.add_argument("--first", help="vendor/model that answers first, --model taking over where it isn't sure")
    parser.add_argument("--jobs", type=int, default=2)
    parser.add_argument("--unasked", action="store_true",
                        help="its reads run without asking, so it may try queries of its own")
    parser.add_argument("--timeout", type=int, default=180)
    parser.add_argument("--app", default=str(ROOT / "target/debug/sequelizer"))
    parser.add_argument("--flights", type=int, metavar="ID",
                        help="ask flights.tsv of the store's saved connection ID instead (its database called flights)")
    parser.add_argument("--hard", action="store_true", help="ask hard.tsv of sqz_hard, the harder database")
    parser.add_argument("--most", type=float, default=5.0, help="stop once this many dollars are spent")
    parser.add_argument("--sum", help="add the totals to this file, a line of JSON")
    parser.add_argument("--lake", action="store_true",
                        help="ask questions.tsv of a DuckLake holding the demo database's rows")
    parser.add_argument("--sqlite", action="store_true",
                        help="ask questions.tsv of a SQLite file holding the demo database's rows")
    parser.add_argument("--turso", action="store_true",
                        help="ask questions.tsv of a libSQL server holding the demo database's rows")
    parser.add_argument("--mysql", action="store_true",
                        help="ask questions.tsv of the MySQL 8.4 test server holding the demo database's rows")
    parser.add_argument("--mariadb", action="store_true",
                        help="ask questions.tsv of the MariaDB 11.8 test server holding the demo database's rows")
    parser.add_argument("--log", help="write each question's query and answer to this file")
    args = parser.parse_args()
    others = [name for name in ("lake", "sqlite", "turso", "mysql", "mariadb") if getattr(args, name)]
    if len(others) + bool(args.flights) + args.hard > 1:
        parser.error("--hard, --lake, --sqlite, --turso, --mysql, --mariadb and --flights are asked one at a time")
    on = others[0] if others else None
    only = {int(n) for n in args.only.split(",") if n.strip()}
    asked = questions(only, Path(__file__).with_name("flights.tsv") if args.flights
                      else HARD if args.hard else QUESTIONS)
    database = "flights" if args.flights else "sqz_hard" if args.hard else "sqz_demo"
    if args.hard:
        ready(database, HARD.with_name("hard.sql"))
    elif not args.flights:
        ready()
    if args.lake:
        ready_lake()
    if args.sqlite or args.turso:
        ready_sqlite()
    if on in MYSQLS:
        ready_mysql(on)
    if args.turso:
        atexit.register(stop_turso)
        ready_turso()
    work = [(q, run) for q in asked for run in range(args.runs)]
    results = {q["n"]: [] for q in asked}
    spent, told, cached, written, requests = 0.0, 0, 0, 0, 0
    moved = {True: 0, False: 0}  # those that moved up, by whether they came out right
    charts = {True: 0, False: 0}
    with concurrent.futures.ThreadPoolExecutor(max_workers=args.jobs) as pool:
        futures = {pool.submit(ask, q, args.store, args.model, args.first, args.timeout, args.app, args.unasked,
                               args.flights, on, database): q
                   for q, _ in work}
        for future in concurrent.futures.as_completed(futures):
            q = futures[future]
            if future.cancelled():
                continue
            seen, took, (cost, tokens_in, kept, tokens_out, steps) = future.result()
            ok, why = score(q, seen, database, on)
            drawn = ""
            moved[ok] += seen["moved"]
            if q["charts"] and seen["ran"]:
                suits = seen["chart"] in q["charts"]
                charts[suits] += 1
                drawn = "" if suits else f"  [drawn as {seen['chart']}, not {'/'.join(q['charts'])}]"
            if args.log:
                with open(args.log, "a") as log:
                    log.write(f"## {q['n']} {'pass' if ok else 'FAIL ' + why}\n{q['question']}\n"
                              f"{took:.0f} s, {cost * 100:.2f} cents, {steps} requests, {tokens_in} in "
                              f"({kept} cached), {tokens_out} out{' moved up' if seen['moved'] else ''}{drawn}\n{seen['ran']}\n-- {seen['said']}\n\n")
            spent, told, cached = spent + cost, told + tokens_in, cached + kept
            written, requests = written + tokens_out, requests + steps
            if spent >= args.most:
                for waiting in futures:
                    waiting.cancel()
            results[q["n"]].append((ok, why, took))
            print(f"  {q['n']:>2} {'pass' if ok else 'FAIL'} {took:5.0f} s  {q['question'][:60]}"
                  + ("" if ok else f"  — {why}") + drawn, flush=True)
    print()
    asked = [q for q in asked if results[q["n"]]]
    if not asked:
        sys.exit("nothing was asked")
    steady = flaky = failing = 0
    for q in asked:
        passes = sum(ok for ok, _, _ in results[q["n"]])
        runs = len(results[q["n"]])
        verdict = "steady" if passes == runs else "failing" if passes == 0 else "flaky"
        steady += verdict == "steady"
        flaky += verdict == "flaky"
        failing += verdict == "failing"
        print(f"{q['n']:>2} {verdict:<8} {passes}/{runs}  {q['kind']:<8} {q['question']}")
    print(f"\n{steady} steady, {flaky} flaky, {failing} failing of {len(asked)}; "
          f"{told + written:,} tokens, ${spent:.2f}")
    every = [one for q in asked for one in results[q["n"]]]
    seconds = sorted(took for _, _, took in every)
    total = {"asked": len(every), "right": sum(ok for ok, _, _ in every), "usd": round(spent, 4),
             "cents_each": round(100 * spent / len(every), 3), "requests": requests, "in": told,
             "cached_share": round(cached / max(told, 1), 3), "out": written,
             "median_s": round(statistics.median(seconds), 1),
             "p90_s": round(seconds[int(0.9 * (len(seconds) - 1))], 1),
             "charts_right": charts[True], "charts_wrong": charts[False],
             "moved_right": moved[True], "moved_wrong": moved[False]}
    print(", ".join(f"{name} {amount}" for name, amount in total.items()))
    if args.sum:
        with open(args.sum, "a") as file:
            file.write(json.dumps({"log": args.log, "model": args.model, "first": args.first, **total}) + "\n")
    return 0 if failing == 0 and flaky == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
