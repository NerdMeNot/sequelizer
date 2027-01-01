//! What the assistant is told at the start of every question, its tools,
//! and the tools that need only the catalog.
//!
//! The brief says which database it is, what the person is looking at, the
//! tables the question seems to need, and the rules: it never changes the
//! database, and it runs reads only when the connection allows it. The
//! rules are told so the model doesn't try; they are enforced elsewhere.

use std::borrow::Cow;
use std::fmt::Write as _;

use crate::card::Card;
use crate::facts;
use crate::knowledge::{self, KNOWLEDGE_BYTES};
use crate::place::{Place, write_places};
use crate::{Budget, Catalog, Change, Name, Selection, Table, select, select_with};

/// A tool the assistant may call: its name, what it does, and its text
/// arguments with what each is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub arguments: &'static [(&'static str, &'static str)],
}

pub const DESCRIBE_TABLE: ToolSpec = ToolSpec {
    name: "describe_table",
    description: "Columns, types, keys, comments and row estimate of one table or view, from the catalog. Runs nothing on the database.",
    arguments: &[(
        "table",
        "The table's name, schema-qualified (sales.orders) or bare when only one schema has it",
    )],
};

pub const FIND_TABLES: ToolSpec = ToolSpec {
    name: "find_tables",
    description: "Tables whose names, columns or comments match some words, best first, from the catalog. Runs nothing on the database.",
    arguments: &[("words", "A few words describing what you are looking for")],
};

pub const FACTS: ToolSpec = ToolSpec {
    name: "facts",
    description: "What people recorded about some columns of one table: meanings, units, time zones and codes. Use it for the columns listed as \"Also described\". Runs nothing on the database.",
    arguments: &[
        ("table", "The table's name, schema-qualified (sales.orders)"),
        (
            "columns",
            "Column names, separated by commas; empty for every described column",
        ),
    ],
};

pub const RUN_QUERY: ToolSpec = ToolSpec {
    name: "run_query",
    description: "Runs one SELECT on the database, read-only, with a timeout and a row limit, and returns its rows as text. Prefer aggregates and LIMIT to listing many rows. Anything that writes is refused.",
    arguments: &[("sql", "One SELECT statement, without a trailing semicolon")],
};

pub const EXPLAIN: ToolSpec = ToolSpec {
    name: "explain",
    description: "The database's plan for one SELECT, without running it: which indexes and joins it would use and its estimates.",
    arguments: &[("sql", "One SELECT statement")],
};

pub const EXPLAIN_ANALYZE: ToolSpec = ToolSpec {
    name: "explain_analyze",
    description: "Runs one SELECT for real, read-only and rolled back, to time each step of its plan; only the plan comes back, never rows. The person is asked first and may refuse: use explain unless the timings matter.",
    arguments: &[("sql", "One SELECT statement")],
};

/// The tools offered: the catalog's always, the database's only where the
/// AI may run reads.
#[must_use]
pub fn tools(reads: bool) -> &'static [ToolSpec] {
    if reads {
        &[
            DESCRIBE_TABLE,
            FIND_TABLES,
            FACTS,
            RUN_QUERY,
            EXPLAIN,
            EXPLAIN_ANALYZE,
        ]
    } else {
        &[DESCRIBE_TABLE, FIND_TABLES, FACTS]
    }
}

/// What the AI's reads may cost on this connection, when it may run any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reads {
    /// Rows of each result sent to the model.
    pub rows: u32,
    pub timeout_secs: u64,
    /// Whether personal columns are left out or redacted.
    pub withholds_personal: bool,
}

/// How SQL written for the person reads rows: a page, not the whole table,
/// unless they ask for everything, which Export streams to a file.
const LIMIT_RULE: &str = "- SQL you write for the person that lists rows ends with LIMIT 100 (or the number they name), unless it is an aggregate. If they ask for everything (all rows, a download, an export), leave the LIMIT off and say in one short line that Export, in the results, streams it to a file rather than showing it all.\n";

/// The most of each thing the person is looking at that goes with a
/// question: a long statement or page is cut there, and the model told.
pub const LOOKING_AT_CHARS: usize = 4_000;

/// What people wrote about one table: its text, kept by a person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Known<'a> {
    pub table: &'a Name,
    pub text: &'a str,
    /// The table's columns when it was written
    /// ([`knowledge::shape`]); `None` if they weren't kept.
    pub shape: Option<&'a str>,
}

/// A table's text that went with a question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Used {
    /// Its place in [`Brief::knowledge`].
    pub at: usize,
    /// How the table changed since it was written, if it did.
    pub changed: Option<Change>,
    /// Only its first [`KNOWLEDGE_BYTES`] went.
    pub cut: bool,
}

/// Tables' facts as words, owned while a question is matched.
struct Described<'a>(Vec<(&'a Name, String)>);

impl Described<'_> {
    fn refs(&self) -> Vec<(&Name, &str)> {
        self.0
            .iter()
            .map(|(name, words)| (*name, words.as_str()))
            .collect()
    }
}

/// The most of all tables' texts that goes with one question, in bytes:
/// three tables' worth at their largest.
pub const KNOWLEDGE_TOTAL_BYTES: usize = KNOWLEDGE_BYTES * 3;

/// What is behind a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Behind {
    /// A server others use too, with roles and statistics.
    Server,
    /// A lake: read with `DuckDB`'s SQL, with every change kept and no
    /// server behind it.
    Lake,
    /// A `DuckDB` file.
    DuckDbFile,
    /// A `SQLite` file.
    SqliteFile,
    /// A `MySQL` server.
    MySql,
    /// `MySQL`'s near twin, whose SQL differs in a few forms.
    MariaDb,
}

/// Everything the brief is written from.
#[derive(Debug, Clone, Copy)]
pub struct Brief<'a> {
    /// The engine and its version, as people say it: "PostgreSQL 16".
    pub engine: &'a str,
    pub database: &'a str,
    /// What is behind the connection: which screens there are, and whose
    /// SQL is written.
    pub on: Behind,
    /// "production", "staging"…, when the connection says.
    pub environment: Option<&'a str>,
    /// `None`: the AI may not run anything here, only write SQL.
    pub reads: Option<Reads>,
    /// The "Looking at" tray: what the person is looking at, as label and
    /// text, already cut to what the connection's privacy allows.
    pub looking_at: &'a [(&'a str, &'a str)],
    /// What people wrote about this database as a whole.
    pub about: Option<&'a str>,
    /// What people wrote about its tables. Those about the tables chosen
    /// go with them, most relevant first, within
    /// [`KNOWLEDGE_TOTAL_BYTES`].
    pub knowledge: &'a [Known<'a>],
    /// The person may approve writes the AI drafts (INSERT, UPDATE,
    /// DELETE), each one, to run.
    pub drafts_writes: bool,
    /// Why the database's tables couldn't be read, if they couldn't: the
    /// model is told, rather than shown an empty catalog it would take
    /// for an empty database.
    pub unread: Option<&'a str>,
}

/// How a lake's SQL differs from a server's: said wherever SQL is written.
const LAKE_RULE: &str = "- This is a DuckLake, read with DuckDB: write DuckDB's SQL. It has no keys, indexes, roles or sequences. A table is read as it was with FROM t AT (VERSION => <snapshot>) or AT (TIMESTAMP => <time>).\n";

/// The same, for a `DuckDB` file.
const DUCKDB_RULE: &str = "- This is a DuckDB file: write DuckDB's SQL. It has no roles or logins. Read only its own tables, never files or other databases, unless the person asks for one.\n";

/// The same, for a `SQLite` file.
const SQLITE_RULE: &str = "- This is a SQLite file: write SQLite's SQL. It has no roles, no comments, no ILIKE (LIKE ignores case for a to z), no :: casts and no date_trunc. A date or time is text (2026-05-01 10:00:00) or a number of seconds: go by the column's type and known values, group by date(at), date(at, 'start of month') or date(at, 'start of year') (date(at, 'unixepoch', 'start of month') where it is seconds) and compare text with text. A division of whole numbers drops the rest: write 1.0 * a / b.\n";

/// The same, for `MySQL`.
const MYSQL_RULE: &str = "- This is MySQL: write MySQL's SQL. Names that need quotes take backticks, texts single quotes. There is no FILTER (use SUM(CASE WHEN … THEN 1 ELSE 0 END)), no FULL JOIN, no ILIKE (LIKE ignores case already), no :: casts, no date_trunc, no DISTINCT ON and no NULLS LAST. Group by a month with DATE_FORMAT(at, '%Y-%m-01'), a day with DATE(at), a week with DATE_SUB(DATE(at), INTERVAL WEEKDAY(at) DAY), a year with YEAR(at). Days are taken from a date with INTERVAL: at >= '2026-05-01' AND at < '2026-05-01' + INTERVAL 1 MONTH. Every column selected is in GROUP BY or in an aggregate. A LIMIT isn't allowed inside IN (SELECT …): join to it instead. Write a table's name alone, never with main. before it.\n";

/// The same, for `MariaDB`, whose JSON has no arrows.
const MARIADB_RULE: &str = "- This is MariaDB: write MariaDB's SQL. Names that need quotes take backticks, texts single quotes. There is no FILTER (use SUM(CASE WHEN … THEN 1 ELSE 0 END)), no FULL JOIN, no ILIKE (LIKE ignores case already), no :: casts, no date_trunc, no LATERAL, no DISTINCT ON and no NULLS LAST; JSON is read with JSON_VALUE(doc, '$.a'), never with -> or ->>. Group by a month with DATE_FORMAT(at, '%Y-%m-01'), a day with DATE(at), a week with DATE_SUB(DATE(at), INTERVAL WEEKDAY(at) DAY), a year with YEAR(at). Days are taken from a date with INTERVAL: at >= '2026-05-01' AND at < '2026-05-01' + INTERVAL 1 MONTH. Every column selected is in GROUP BY or in an aggregate. A LIMIT isn't allowed inside IN (SELECT …): join to it instead. Write a table's name alone, never with main. before it.\n";

impl Behind {
    /// A server others use too, with logins and statistics.
    pub(crate) const fn is_server(self) -> bool {
        matches!(self, Self::Server | Self::MySql | Self::MariaDb)
    }

    /// What is said of its SQL, where it isn't a server's own.
    pub(crate) const fn rule(self) -> &'static str {
        match self {
            Self::Server => "",
            Self::Lake => LAKE_RULE,
            Self::DuckDbFile => DUCKDB_RULE,
            Self::SqliteFile => SQLITE_RULE,
            Self::MySql => MYSQL_RULE,
            Self::MariaDb => MARIADB_RULE,
        }
    }
}

impl Brief<'_> {
    /// The system preamble for `question`: the rules, the tray, and the
    /// tables `question` seems to need from `catalog`, within `budget`.
    #[must_use]
    pub fn preamble(&self, catalog: &Catalog, question: &str, budget: Budget) -> String {
        self.preamble_noticing(catalog, question, budget).0
    }

    /// As [`Self::preamble`], with which of [`Self::knowledge`]'s texts
    /// went in.
    #[must_use]
    pub fn preamble_noticing(
        &self,
        catalog: &Catalog,
        question: &str,
        budget: Budget,
    ) -> (String, Vec<Used>) {
        let described = self.described();
        let selection = select_with(catalog, question, budget, &described.refs());
        (
            self.write(catalog, &selection),
            self.used(catalog, &selection),
        )
    }

    /// The texts about the chosen tables, most relevant first, as many
    /// as fit in [`KNOWLEDGE_TOTAL_BYTES`].
    fn used(&self, catalog: &Catalog, selection: &Selection<'_>) -> Vec<Used> {
        let mut room = KNOWLEDGE_TOTAL_BYTES;
        selection
            .tables
            .iter()
            .filter_map(|table| {
                let at = self.knowledge.iter().position(|known| {
                    known.table.schema == table.name.schema
                        && known.table.table == table.name.table
                        && !known.text.trim().is_empty()
                })?;
                let known = self.knowledge.get(at)?;
                let now = catalog.get(&table.name);
                let sent = self.sent(known, &selection.question, now);
                if sent.trim().is_empty() {
                    return None;
                }
                let (sent, cut) = knowledge::within(&sent);
                room = room.checked_sub(sent.len())?;
                let changed = known
                    .shape
                    .zip(now)
                    .and_then(|(shape, now)| knowledge::since(shape, now));
                Some(Used { at, changed, cut })
            })
            .collect()
    }

    /// Each table's facts, as words a question is matched against.
    fn described(&self) -> Described<'_> {
        Described(
            self.knowledge
                .iter()
                .filter(|known| facts::is_facts(known.text))
                .filter_map(|known| {
                    Some((known.table, facts::read_table(known.text).ok()?.words()))
                })
                .collect(),
        )
    }

    /// The tables `question` would pick and why, without sending anything:
    /// what Database › Knowledge's Try a question shows.
    #[must_use]
    pub fn picks(&self, catalog: &Catalog, question: &str, budget: Budget) -> Vec<crate::Pick> {
        crate::picks(catalog, question, budget, &self.described().refs())
    }

    /// The database's facts, when its text is facts that read.
    fn database_facts(&self) -> Option<facts::DatabaseFacts> {
        self.about
            .filter(|about| facts::is_facts(about))
            .and_then(|about| facts::read_database(about).ok())
    }

    /// What goes with `question` of one table's text: its facts as far as
    /// the question (and the terms it uses) reaches, or the text as
    /// written before facts existed.
    ///
    /// Facts naming a column `now` (the table as the catalog has it) lacks
    /// aren't sent: they are out of date until a person moves or drops
    /// them.
    fn sent<'k>(&self, known: &Known<'k>, question: &str, now: Option<&Table>) -> Cow<'k, str> {
        if !facts::is_facts(known.text) {
            return Cow::Borrowed(known.text);
        }
        // Facts that don't read aren't sent: the Knowledge tab says so.
        let Ok(table) = facts::read_table(known.text) else {
            return Cow::Borrowed("");
        };
        let table = match now {
            Some(now) => table.fitted(now).0,
            None => table,
        };
        let database = self.database_facts().unwrap_or_default();
        let terms = facts::terms_in(&database, question);
        let texts: Vec<&str> = std::iter::once(question)
            .chain(terms.iter().map(|term| &*term.sql))
            .collect();
        let touch = facts::touched(&table, &texts);
        Cow::Owned(facts::render(known.table, &table, &touch))
    }

    /// What people wrote about the database, if anything.
    fn write_about(&self, text: &mut String) {
        let Some(about) = self.about.filter(|about| !about.trim().is_empty()) else {
            return;
        };
        let about: Cow<'_, str> = match self.database_facts() {
            Some(database) => Cow::Owned(facts::render_database(&database)),
            None if facts::is_facts(about) => return,
            None => Cow::Borrowed(about),
        };
        if about.trim().is_empty() {
            return;
        }
        let (sent, cut) = knowledge::within(&about);
        text.push_str(
            "\nWhat people wrote about this database (kept by a person; trust it over guesses):\n",
        );
        text.push_str(sent.trim_end());
        text.push('\n');
        if cut {
            text.push_str("(The rest was cut for size.)\n");
        }
    }

    /// What people wrote about schemas: those the chosen tables are in,
    /// and every one whose tables are to be left out. A schema's text is
    /// the knowledge with no table name.
    fn write_schemas(&self, text: &mut String, selection: &Selection<'_>) {
        let said: String = self
            .knowledge
            .iter()
            .filter(|known| known.table.table.is_empty() && facts::is_facts(known.text))
            .filter_map(|known| {
                let schema = &*known.table.schema;
                let facts = facts::read_schema(known.text).ok()?;
                let chosen = selection.tables.iter().any(|t| *t.name.schema == *schema);
                (chosen || facts.leave_out).then(|| facts::render_schema(schema, &facts))
            })
            .collect();
        if said.is_empty() {
            return;
        }
        let (sent, cut) = knowledge::within(&said);
        text.push_str(
            "\nWhat people wrote about the schemas (kept by a person; trust it over guesses):\n",
        );
        text.push_str(sent.trim_end());
        text.push('\n');
        if cut {
            text.push_str("(The rest was cut for size.)\n");
        }
    }

    /// What people wrote about the chosen tables.
    fn write_knowledge(
        &self,
        text: &mut String,
        catalog: &Catalog,
        selection: &Selection<'_>,
    ) -> std::fmt::Result {
        let used = self.used(catalog, selection);
        if used.is_empty() {
            return Ok(());
        }
        text.push_str("\nWhat people wrote about these tables (kept by a person; trust it over guesses, and say when you used it):\n");
        for one in &used {
            let Some(known) = self.knowledge.get(one.at) else {
                continue;
            };
            let now = catalog.get(known.table);
            let sent = self.sent(known, &selection.question, now);
            let (sent, _) = knowledge::within(&sent);
            writeln!(
                text,
                "\n### {}.{}\n{}",
                known.table.schema,
                known.table.table,
                sent.trim_end()
            )?;
            if one.cut {
                text.push_str("(The rest was cut for size.)\n");
            }
            if let Some(change) = &one.changed {
                writeln!(
                    text,
                    "(Out of date: the table changed since this was written ({change}). Where it disagrees with the catalog, the catalog is right: say so if it matters.)"
                )?;
            }
        }
        Ok(())
    }

    /// The system preamble for editing one statement in the SQL editor:
    /// `sql` rewritten as `instruction` asks, with the tables both seem
    /// to need. The model sees only the catalog, never rows.
    #[must_use]
    pub fn edit_preamble(
        &self,
        catalog: &Catalog,
        sql: &str,
        instruction: &str,
        budget: Budget,
    ) -> String {
        // The tables are picked from both: the statement names some, the
        // request others.
        let wanted = format!("{instruction}\n{sql}");
        let described = self.described();
        let selection = select_with(catalog, &wanted, budget, &described.refs());
        let mut text = String::with_capacity(selection.text.len() + sql.len() + 1_000);
        // Writing to a String cannot fail.
        self.write_edit(&mut text, catalog, &selection, sql)
            .unwrap_or_default();
        text
    }

    fn write_edit(
        &self,
        text: &mut String,
        catalog: &Catalog,
        selection: &Selection<'_>,
        sql: &str,
    ) -> std::fmt::Result {
        writeln!(
            text,
            "You edit SQL in Sequelizer's editor, for the {} database \"{}\".",
            self.engine, self.database
        )?;
        if sql.trim().is_empty() {
            // Nothing there yet: the person asks for a new statement.
            text.push_str(
                "\nRules:\n\
                 - Write the one statement the person asks for, to go where their cursor is.\n\
                 - Reply with it in one ```sql block, ending with a semicolon, then at most one short sentence on what it does.\n\
                 - Nothing runs: the person reads it and keeps it in the editor or not.\n\
                 - Use only tables and columns that exist; look up ones you are not shown with find_tables and describe_table.\n\
                 - If what they ask isn't clear enough to write, ask one short question and give no SQL.\n\
                 - Every condition comes from the person's words, or from something known that says rows never count (tests, deleted rows, duplicates). Where what is known keeps only some rows because of a definition (only those over a size, say), that isn't a rule: use it only when they ask for that very thing.\n",
            );
            text.push_str(LIMIT_RULE);
        } else {
            text.push_str(
                "\nRules:\n\
                 - Rewrite the statement below as the person asks. Keep everything they did not ask to change: layout, comments, names, case.\n\
                 - Reply with the whole rewritten statement in one ```sql block, then at most one short sentence on what changed.\n\
                 - Nothing runs: the person reads your change and applies it to the editor. Never add other statements.\n\
                 - Use only tables and columns that exist; look up ones you are not shown with find_tables and describe_table.\n\
                 - If it can't be done in this statement, say why in one sentence and give no SQL.\n\
                 - Never add a LIMIT the person didn't ask for: the statement is theirs.\n",
            );
            writeln!(text, "\nThe statement:\n```sql\n{}\n```", sql.trim_end())?;
        }
        text.push_str(self.on.rule());
        self.write_about(text);
        self.write_schemas(text, selection);
        self.write_knowledge(text, catalog, selection)?;
        if !catalog.is_empty() {
            text.push_str("\nTables that may matter (from the catalog):\n");
            text.push_str(&selection.text);
        }
        Ok(())
    }

    fn write(&self, catalog: &Catalog, selection: &Selection<'_>) -> String {
        let mut text = String::with_capacity(selection.text.len() + 1_500);
        // Writing to a String cannot fail.
        self.write_to(&mut text, catalog, selection)
            .unwrap_or_default();
        text
    }

    fn write_to(
        &self,
        text: &mut String,
        catalog: &Catalog,
        selection: &Selection<'_>,
    ) -> std::fmt::Result {
        write!(
            text,
            "You are the assistant in Sequelizer, a database client. You answer questions about the {} database \"{}\"",
            self.engine, self.database
        )?;
        match self.environment {
            Some(environment) => writeln!(text, " ({environment}).")?,
            None => writeln!(text, ".")?,
        }
        text.push_str(if self.drafts_writes {
            "\nRules:\n\
             - You never change the database yourself. A change to rows (INSERT, UPDATE, DELETE) you may draft as one statement in its own ```sql block: the person can try it and approve it to run, and nothing runs until they do. Keep it to the rows asked about, with a WHERE that names them.\n\
             - Schema changes, GRANTs and server settings are never run from here: write them as SQL for the person to run themselves, and say so.\n"
        } else {
            "\nRules:\n\
             - You never change the database. Anything that would (INSERT, UPDATE, DELETE, DDL, GRANT) you write as SQL in a ```sql block for the person to run themselves, and say it has not run.\n"
        });
        match self.reads {
            Some(reads) => {
                writeln!(
                    text,
                    "- You may run one SELECT at a time with run_query. It runs read-only, stops after {} s, and you see at most {} rows. Prefer counts and aggregates to listing rows.",
                    reads.timeout_secs, reads.rows
                )?;
                text.push_str("- explain plans a query without running it. explain_analyze runs it to time each step, and asks the person first: use it only when the timings matter, and if they say no, carry on with explain.\n");
                if reads.withholds_personal {
                    text.push_str("- Columns marked personal are left out or redacted from what you see, and a query that filters, joins, groups or sorts on one, or works one into an expression, is refused; don't try to work around that.\n");
                }
            }
            None => text.push_str(
                "- You cannot run queries on this connection. Write the SQL in a ```sql block for the person to run, and say what it will show.\n",
            ),
        }
        text.push_str(
            "- Look up tables you are not shown with find_tables and describe_table rather than guessing names.\n\
             - Answer briefly, in plain words. The person sees every query you ran, so don't repeat it unless asked. Put SQL meant for them in ```sql blocks.\n\
             - If the question could mean things that need different answers (which table, which time span, which measure) and nothing the person is looking at settles it, don't guess: ask one short question, with the likely readings as a short list. If one reading is clearly likeliest, answer that and say in a few words what you took it to mean.\n\
             - You help with this database and with SQL. Asked about something else, say so in one sentence and offer what you can do here. A greeting, or \"what can you do\", gets two lines at most: what you can look at in this database, and one question worth asking.\n\
             - If something kept from you (a withheld column, a query refused, a row limit) limits the answer, say so in one short line, so the person knows the answer is partial.\n",
        );
        text.push_str(LIMIT_RULE);
        write_places(text, self.on);
        if !self.looking_at.is_empty() {
            text.push_str("\nThe person is looking at:\n");
            for (label, value) in self.looking_at {
                match value.char_indices().nth(LOOKING_AT_CHARS) {
                    Some((at, _)) => writeln!(
                        text,
                        "- {label} (only its first {LOOKING_AT_CHARS} characters; the rest wasn't sent): {}…",
                        value.get(..at).unwrap_or_default()
                    )?,
                    None => writeln!(text, "- {label}: {value}")?,
                }
            }
        }
        self.write_about(text);
        self.write_schemas(text, selection);
        if let Some(why) = self.unread {
            writeln!(
                text,
                "\nThe database's tables couldn't be read ({why}), so neither you nor find_tables can see them. Don't take the database for empty: say its tables couldn't be read, and answer what you can without them."
            )?;
            return Ok(());
        }
        if catalog.is_empty() {
            text.push_str("\nThe database has no tables you can see.\n");
            return Ok(());
        }
        self.write_knowledge(text, catalog, selection)?;
        text.push_str("\nTables that may matter (from the catalog; row counts are estimates):\n");
        text.push_str(&selection.text);
        let rest = catalog.len().saturating_sub(selection.tables.len());
        if rest > 0 {
            writeln!(
                text,
                "\n{rest} other tables are not shown; find them with find_tables."
            )?;
        }
        Ok(())
    }
}

/// `describe_table`: the table's card, or why there is none.
pub fn describe(catalog: &Catalog, name: &str) -> Result<String, String> {
    let name = name.trim().trim_matches('"');
    let (schema, table) = match name.rsplit_once('.') {
        Some((schema, table)) => (Some(schema.trim_matches('"')), table.trim_matches('"')),
        None => (None, name),
    };
    let found: Vec<&Table> = catalog
        .readable()
        .filter(|t| {
            t.name.table.eq_ignore_ascii_case(table)
                && schema.is_none_or(|schema| t.name.schema.eq_ignore_ascii_case(schema))
        })
        .collect();
    match found.as_slice() {
        [one] => Ok(Card(one).to_string()),
        [] => Err(format!(
            "No table or view named {name}. Use find_tables to search."
        )),
        several => Err(format!(
            "{name} is in several schemas: {}. Name one.",
            several
                .iter()
                .map(|t| t.name.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// `facts`: what people recorded about `columns` (comma-separated; empty
/// for all) of the table `name`, or why there is nothing.
///
/// # Errors
/// No facts are kept for the table, or they don't name those columns.
pub fn facts_about(knowledge: &[Known<'_>], name: &str, columns: &str) -> Result<String, String> {
    let name = name.trim().trim_matches('"');
    let (schema, table) = match name.rsplit_once('.') {
        Some((schema, table)) => (Some(schema.trim_matches('"')), table.trim_matches('"')),
        None => (None, name),
    };
    let found = knowledge.iter().find(|known| {
        known.table.table.eq_ignore_ascii_case(table)
            && schema.is_none_or(|schema| known.table.schema.eq_ignore_ascii_case(schema))
            && facts::is_facts(known.text)
    });
    let Some(known) = found else {
        return Err(format!(
            "Nothing is recorded about {name}'s columns. Use describe_table for what the catalog says."
        ));
    };
    let Ok(recorded) = facts::read_table(known.text) else {
        return Err(format!(
            "What is recorded about {name} can't be read right now."
        ));
    };
    let wanted: Vec<Box<str>> = columns
        .split(',')
        .map(|c| c.trim().trim_matches('"'))
        .filter(|c| !c.is_empty())
        .filter_map(|c| {
            recorded
                .columns
                .iter()
                .find(|f| f.name.eq_ignore_ascii_case(c))
                .map(|f| f.name.clone())
        })
        .collect();
    let touch = if columns.trim().is_empty() {
        facts::Touch::All
    } else if wanted.is_empty() {
        return Err(format!(
            "Nothing is recorded about those columns of {name}."
        ));
    } else {
        facts::Touch::Columns(wanted)
    };
    Ok(facts::render(known.table, &recorded, &touch))
}

/// `find_tables`: the best matches' names, with each one's comment.
#[must_use]
pub fn find(catalog: &Catalog, words: &str) -> String {
    let selection = select(catalog, words, Budget::default().with_max_tables(15));
    if selection.fallback || selection.tables.is_empty() {
        return "Nothing matched those words.".to_owned();
    }
    selection
        .tables
        .iter()
        .fold(String::new(), |mut text, table| {
            text.push_str(&table.name.to_string());
            if let Some(comment) = &table.comment {
                text.push_str("  -- ");
                text.push_str(comment);
            }
            text.push('\n');
            text
        })
}

/// The most text a query result may take in the conversation.
const RESULT_BYTES: usize = 12_000;
/// The longest a cell is written out.
const CELL_CHARS: usize = 200;

/// A query's result written for the model: a header, then tab-separated
/// rows, cut to a size a model reads well. `NULL` is written as `NULL`.
#[must_use]
pub fn result_text<R: AsRef<[Option<Box<str>>]>>(
    columns: &[Box<str>],
    rows: &[R],
    more: bool,
    withheld: &[Box<str>],
) -> String {
    result_within(RESULT_BYTES, columns, rows, more, withheld).0
}

/// As [`result_text`], cut to `bytes`, with how many of the rows are in it.
#[must_use]
pub fn result_within<R: AsRef<[Option<Box<str>>]>>(
    bytes: usize,
    columns: &[Box<str>],
    rows: &[R],
    more: bool,
    withheld: &[Box<str>],
) -> (String, usize) {
    let header = columns
        .iter()
        .map(AsRef::as_ref)
        .collect::<Vec<&str>>()
        .join("\t");
    let mut text = format!(
        "{} rows{}\n{header}\n",
        rows.len(),
        if more { " (more not fetched)" } else { "" }
    );
    let mut shown = 0;
    for row in rows {
        let line = row
            .as_ref()
            .iter()
            .map(|cell| match cell {
                None => "NULL".to_owned(),
                Some(value) => cut(value),
            })
            .collect::<Vec<String>>()
            .join("\t");
        if text.len() + line.len() + 1 > bytes {
            break;
        }
        text.push_str(&line);
        text.push('\n');
        shown += 1;
    }
    if shown < rows.len() {
        // Writing to a String cannot fail.
        writeln!(text, "… {} more rows not shown", rows.len() - shown).unwrap_or_default();
    }
    if !withheld.is_empty() {
        writeln!(
            text,
            "Personal columns withheld: {}",
            withheld
                .iter()
                .map(AsRef::as_ref)
                .collect::<Vec<&str>>()
                .join(", ")
        )
        .unwrap_or_default();
    }
    (text, shown)
}

fn cut(value: &str) -> String {
    let flat = value.replace(['\t', '\n', '\r'], " ");
    match flat.char_indices().nth(CELL_CHARS) {
        Some((at, _)) => format!("{}…", flat.get(..at).unwrap_or_default()),
        None => flat,
    }
}

/// One piece of an answer: words, SQL written for the person, or a place
/// in Sequelizer the answer sends them to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part<'a> {
    Text(&'a str),
    Sql(&'a str),
    Go(Place<'a>),
}

/// An answer split at its fenced code blocks. A `` ```sql `` block (or one
/// with no language) is SQL; others stay text. An unclosed block runs to the end.
#[must_use]
pub fn parts(answer: &str) -> Vec<Part<'_>> {
    let mut parts = Vec::new();
    let mut rest = answer;
    while let Some(open) = rest.find("```") {
        words(rest.get(..open).unwrap_or_default(), &mut parts);
        let after_fence = rest.get(open + 3..).unwrap_or_default();
        let (language, body) = after_fence.split_once('\n').unwrap_or((after_fence, ""));
        let (code, next) = body.split_once("```").unwrap_or((body, ""));
        let code = code.trim();
        let language = language.trim().to_ascii_lowercase();
        if !code.is_empty() {
            if language.is_empty() || language == "sql" || language == "postgresql" {
                parts.push(Part::Sql(code));
            } else {
                parts.push(Part::Text(code));
            }
        }
        rest = next;
    }
    words(rest, &mut parts);
    parts
}

/// A block still being written when an answer streams: drawn once whole,
/// as a placeholder until then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Writing {
    /// A fenced block whose closing fence hasn't come.
    Code,
    /// Table rows with nothing after them yet.
    Table,
}

/// How much of a streaming answer can be drawn as it will finally look:
/// words flow in, but a fenced block or a table is held back until it is
/// whole, so nothing is drawn half-built and then redrawn. A link still
/// being written is held back too.
#[must_use]
pub fn drawable(streaming: &str) -> (&str, Option<Writing>) {
    if streaming.matches("```").count() % 2 == 1 {
        let open = streaming.rfind("```").unwrap_or(0);
        return (
            streaming.get(..open).unwrap_or_default(),
            Some(Writing::Code),
        );
    }
    // Start of each line, newest last.
    let starts: Vec<usize> = std::iter::once(0)
        .chain(streaming.match_indices('\n').map(|(at, _)| at + 1))
        .filter(|at| *at < streaming.len())
        .collect();
    let is_row = |at: &usize| {
        streaming
            .get(*at..)
            .and_then(|rest| rest.lines().next())
            .is_some_and(|line| line.trim_start().starts_with('|'))
    };
    let rows = starts.iter().rev().take_while(|at| is_row(at)).count();
    if rows > 0 {
        let first = starts.len().saturating_sub(rows);
        let at = starts.get(first).copied().unwrap_or(0);
        return (
            streaming.get(..at).unwrap_or_default(),
            Some(Writing::Table),
        );
    }
    let last_line = starts.last().copied().unwrap_or(0);
    let tail = streaming.get(last_line..).unwrap_or_default();
    // A fence's first backticks, or a link's open bracket, not yet closed.
    let held = if !tail.is_empty() && tail.trim().chars().all(|c| c == '`') {
        Some(last_line)
    } else {
        tail.rfind('[')
            .filter(|at| !tail.get(*at..).unwrap_or_default().contains(')'))
            .map(|at| last_line + at)
    };
    (
        streaming
            .get(..held.unwrap_or(streaming.len()))
            .unwrap_or(streaming),
        None,
    )
}

/// Words, split at each link to a place: `[Open it](sequelizer:monitor)`
/// becomes a `Go`. A link to anything else keeps only its words.
fn words<'a>(text: &'a str, parts: &mut Vec<Part<'a>>) {
    const LINK: &str = "](sequelizer:";
    let mut rest = text;
    while let Some(middle) = rest.find(LINK) {
        let label_at = rest.get(..middle).and_then(|head| head.rfind('['));
        let target_at = middle + 2;
        let end = rest
            .get(target_at..)
            .and_then(|tail| tail.find(')'))
            .map(|close| target_at + close);
        let (Some(label_at), Some(end)) = (label_at, end) else {
            break;
        };
        push_text(rest.get(..label_at).unwrap_or_default(), parts);
        match rest.get(target_at..end).and_then(Place::parse) {
            Some(place) => parts.push(Part::Go(place)),
            None => push_text(rest.get(label_at + 1..middle).unwrap_or_default(), parts),
        }
        rest = rest.get(end + 1..).unwrap_or_default();
    }
    push_text(rest, parts);
}

fn push_text<'a>(text: &'a str, parts: &mut Vec<Part<'a>>) {
    let text = text.trim();
    if !text.is_empty() {
        parts.push(Part::Text(text));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_edit_brief_holds_the_statement_and_asks_for_one_block() {
        let brief = Brief {
            engine: "PostgreSQL 17",
            database: "shop",
            on: Behind::Server,
            environment: None,
            reads: None,
            looking_at: &[],
            about: None,
            knowledge: &[],
            drafts_writes: false,
            unread: None,
        };
        let text = brief.edit_preamble(
            &Catalog::default(),
            "SELECT * FROM orders\n",
            "only last week",
            Budget::default(),
        );
        assert!(text.contains("```sql\nSELECT * FROM orders\n```"), "{text}");
        assert!(text.contains("one ```sql block"));
        assert!(!text.contains("run_query"));
        let new = brief.edit_preamble(&Catalog::default(), "", "count orders", Budget::default());
        assert!(new.contains("Write the one statement"), "{new}");
        // A new statement that lists rows gets a LIMIT; their own never does.
        assert!(
            new.contains("ends with LIMIT 100 (or the number they name)"),
            "{new}"
        );
        assert!(new.contains("Export, in the results, streams it to a file"));
        assert!(!text.contains("ends with LIMIT 100"), "{text}");
        assert!(
            text.contains("Never add a LIMIT the person didn't ask for"),
            "{text}"
        );
        assert!(!new.contains("The statement:"));
        // "Late means over 15 minutes" is no reason to count only late ones.
        assert!(new.contains("because of a definition"));
    }

    use super::*;
    use crate::{Column, Name};

    fn catalog() -> Catalog {
        Catalog::new(vec![
            Table::new(
                Name::new("sales", "orders"),
                vec![Column::new("id", "bigint"), Column::new("total", "numeric")],
            )
            .with_comment("One row per checkout")
            .with_rows(48_200),
            Table::new(
                Name::new("public", "customers"),
                vec![Column::new("id", "bigint")],
            ),
            Table::new(
                Name::new("audit", "customers"),
                vec![Column::new("id", "bigint")],
            ),
        ])
    }

    #[test]
    fn a_long_tray_is_cut_and_says_so() {
        let long = "x".repeat(LOOKING_AT_CHARS + 10);
        let tray = [("Editor", long.as_str())];
        let brief = Brief {
            engine: "PostgreSQL 16",
            database: "shop",
            on: Behind::Server,
            environment: None,
            reads: None,
            looking_at: &tray,
            about: None,
            knowledge: &[],
            drafts_writes: false,
            unread: None,
        };
        let text = brief.preamble(&catalog(), "orders", Budget::default());
        assert!(text.contains("the rest wasn't sent"));
        assert!(!text.contains(&long));
        assert!(text.contains(&"x".repeat(LOOKING_AT_CHARS)));
    }

    #[test]
    fn the_brief_tells_the_rules_the_tray_and_the_tables() {
        let tray = [("Editor", "select * from sales.orders")];
        let brief = Brief {
            engine: "PostgreSQL 16",
            database: "shop",
            on: Behind::Server,
            environment: Some("production"),
            reads: Some(Reads {
                rows: 50,
                timeout_secs: 30,
                withholds_personal: true,
            }),
            looking_at: &tray,
            about: None,
            knowledge: &[],
            drafts_writes: false,
            unread: None,
        };
        let text = brief.preamble(&catalog(), "orders total", Budget::default());
        assert!(text.contains("\"shop\" (production)"));
        assert!(text.contains("never change the database"));
        assert!(text.contains("at most 50 rows"));
        // SQL for the person lists a page of rows unless they ask for all.
        assert!(text.contains("ends with LIMIT 100 (or the number they name)"));
        assert!(text.contains("If they ask for everything (all rows, a download, an export)"));
        assert!(text.contains("personal"));
        assert!(text.contains("- Editor: select * from sales.orders"));
        assert!(text.contains("sales.orders  ~48.2k rows") || text.contains("sales.orders"));
        let suggest = Brief {
            reads: None,
            ..brief
        }
        .preamble(&catalog(), "x", Budget::default());
        assert!(suggest.contains("cannot run queries"));
        let drafting = Brief {
            drafts_writes: true,
            ..brief
        }
        .preamble(&catalog(), "x", Budget::default());
        assert!(drafting.contains("approve it to run"));
        assert!(drafting.contains("Schema changes, GRANTs"));
        assert!(text.contains("run themselves"));
        assert!(!suggest.contains("run_query"));
        assert!(text.contains("ask one short question"));
        assert!(text.contains("Asked about something else"));
        let unread = Brief {
            unread: Some("permission denied for schema sales"),
            ..brief
        }
        .preamble(&Catalog::default(), "x", Budget::default());
        assert!(unread.contains("couldn't be read (permission denied for schema sales)"));
        assert!(!unread.contains("no tables you can see"));
    }

    fn knowing<'a>(about: Option<&'a str>, knowledge: &'a [Known<'a>]) -> Brief<'a> {
        Brief {
            engine: "PostgreSQL 16",
            database: "shop",
            on: Behind::Server,
            environment: None,
            reads: None,
            looking_at: &[],
            about,
            knowledge,
            drafts_writes: false,
            unread: None,
        }
    }

    #[test]
    fn facts_go_cut_to_what_the_question_touches() {
        let orders = Name::new("sales", "orders");
        let shop = Catalog::new(vec![Table::new(
            orders.clone(),
            vec![
                Column::new("id", "bigint"),
                Column::new("total", "numeric"),
                Column::new("status", "text"),
            ],
        )]);
        let text = "# sequelizer facts 1\nrow: \"One checkout.\"\ncolumns:\n  total:\n    means: \"Including VAT.\"\n  status:\n    codes:\n      lost: \"Never arrived.\"\n";
        let knowledge = [Known {
            table: &orders,
            text,
            shape: None,
        }];
        let about = "# sequelizer facts 1\ntime: UTC\nterms:\n  - name: \"Takings\"\n    sql: \"SUM(total)\"\n    means: \"What came in.\"\n";
        let brief = knowing(Some(about), &knowledge);
        let (text, used) = brief.preamble_noticing(&shop, "lost orders", Budget::default());
        assert_eq!(used.len(), 1);
        assert!(
            text.contains("### sales.orders\nA row: One checkout."),
            "{text}"
        );
        assert!(text.contains("- status: codes: 'lost' = Never arrived."));
        assert!(
            !text.contains("Including VAT"),
            "total wasn't touched: {text}"
        );
        assert!(text.contains(
            "Also described (call facts with sales.orders and the columns to read them): total"
        ));
        assert!(
            text.contains("Times are stored in UTC") && text.contains("- Takings: What came in.")
        );
        assert!(
            !text.contains("sequelizer facts"),
            "the YAML itself never goes"
        );
        // A term the question uses brings the columns its SQL names.
        let text = brief.preamble(&shop, "takings from orders", Budget::default());
        assert!(text.contains("- total: Including VAT."), "{text}");
        // A fact about a column the table lost isn't sent.
        let gone = "# sequelizer facts 1\ncolumns:\n  legacy_status:\n    means: \"Where it was.\"\n  total:\n    means: \"Including VAT.\"\n";
        let stale = [Known {
            table: &orders,
            text: gone,
            shape: None,
        }];
        let text = knowing(None, &stale).preamble(
            &shop,
            "orders legacy status and total",
            Budget::default(),
        );
        assert!(
            text.contains("Including VAT") && !text.contains("Where it was"),
            "{text}"
        );
        // Facts that don't read go as nothing, never as raw text.
        let broken = [Known {
            table: &orders,
            text: "# sequelizer facts 1\nrow: \"open",
            shape: None,
        }];
        let (text, used) =
            knowing(None, &broken).preamble_noticing(&shop, "orders", Budget::default());
        assert_eq!(used, []);
        assert!(!text.contains("open"));
    }

    #[test]
    fn a_schemas_facts_go_with_its_tables_and_a_left_out_one_always() {
        let (sales, audit, hr) = (
            Name::new("sales", ""),
            Name::new("audit", ""),
            Name::new("hr", ""),
        );
        let knowledge = [
            Known {
                table: &sales,
                text: "# sequelizer facts 1\nholds: \"Checkouts and what they cost\"\n",
                shape: None,
            },
            Known {
                table: &audit,
                text: "# sequelizer facts 1\nleave_out: yes\n",
                shape: None,
            },
            Known {
                table: &hr,
                text: "# sequelizer facts 1\nholds: \"People and pay\"\n",
                shape: None,
            },
        ];
        let brief = knowing(None, &knowledge);
        let (text, used) = brief.preamble_noticing(&catalog(), "orders total", Budget::default());
        assert!(
            text.contains("Schema sales holds: Checkouts and what they cost"),
            "{text}"
        );
        assert!(text.contains("Leave schema audit's tables out"), "{text}");
        assert!(!text.contains("People and pay"), "no hr table was chosen");
        assert_eq!(used, [], "a schema's text is no table's");
    }

    #[test]
    fn the_facts_tool_reads_the_columns_asked_for() {
        let orders = Name::new("sales", "orders");
        let text = "# sequelizer facts 1\ncolumns:\n  total:\n    means: \"Including VAT.\"\n  status:\n    means: \"Where it is.\"\n";
        let knowledge = [Known {
            table: &orders,
            text,
            shape: None,
        }];
        let one = facts_about(&knowledge, "sales.orders", "TOTAL").unwrap();
        assert!(
            one.contains("- total: Including VAT.") && !one.contains("Where it is"),
            "{one}"
        );
        let all = facts_about(&knowledge, "orders", "").unwrap();
        assert!(all.contains("Where it is") && all.contains("Including VAT"));
        assert!(facts_about(&knowledge, "orders", "colour").is_err());
        assert!(facts_about(&knowledge, "customers", "").is_err());
        let prose = [Known {
            table: &orders,
            text: "status 9 means lost",
            shape: None,
        }];
        assert!(
            facts_about(&prose, "orders", "").is_err(),
            "prose went whole already"
        );
    }

    #[test]
    fn knowledge_goes_with_the_tables_chosen_before_the_catalog_and_says_which() {
        let (orders, elsewhere) = (Name::new("sales", "orders"), Name::new("hr", "staff"));
        let knowledge = [
            Known {
                table: &elsewhere,
                text: "salaries are yearly",
                shape: None,
            },
            Known {
                table: &orders,
                text: "## Watch out for\n- status 9 means lost",
                shape: None,
            },
        ];
        let brief = knowing(Some("Money is in cents everywhere."), &knowledge);
        let (text, used) = brief.preamble_noticing(&catalog(), "lost orders", Budget::default());
        assert_eq!(
            used,
            [Used {
                at: 1,
                changed: None,
                cut: false
            }]
        );
        assert!(
            text.contains("### sales.orders\n## Watch out for\n- status 9 means lost"),
            "{text}"
        );
        assert!(text.contains("about this database (kept by a person; trust it over guesses):\nMoney is in cents everywhere."));
        assert!(!text.contains("salaries"));
        let (knew, tables) = (
            text.find("### sales.orders").unwrap(),
            text.find("Tables that may matter").unwrap(),
        );
        assert!(knew < tables, "knowledge comes before the catalog's facts");
        // The inline edit is told the same.
        let edit = brief.edit_preamble(
            &catalog(),
            "SELECT * FROM sales.orders",
            "only lost ones",
            Budget::default(),
        );
        assert!(edit.contains("status 9 means lost") && edit.contains("cents everywhere"));
    }

    #[test]
    fn a_text_written_before_the_table_changed_says_so() {
        let orders = Name::new("sales", "orders");
        let then = Table::new(
            orders.clone(),
            vec![
                Column::new("id", "bigint"),
                Column::new("amount", "numeric"),
            ],
        );
        let shape = knowledge::shape(&then);
        let knowledge = [Known {
            table: &orders,
            text: "- amount: in euros",
            shape: Some(&shape),
        }];
        let (text, used) =
            knowing(None, &knowledge).preamble_noticing(&catalog(), "orders", Budget::default());
        let changed = used
            .first()
            .and_then(|u| u.changed.as_ref())
            .expect("out of date");
        assert_eq!(
            changed.to_string(),
            "sales.orders: total added, amount dropped"
        );
        assert!(text.contains("(Out of date: the table changed since this was written (sales.orders: total added, amount dropped)."), "{text}");
    }

    #[test]
    fn a_long_text_is_cut_and_all_texts_share_a_total() {
        let names: Vec<Name> = ["orders", "a", "b", "c"]
            .iter()
            .map(|t| Name::new("sales", t))
            .collect();
        let long = "- a long line about this table\n".repeat(KNOWLEDGE_BYTES / 20);
        let tables: Vec<Table> = names
            .iter()
            .map(|n| Table::new(n.clone(), vec![Column::new("id", "bigint")]))
            .collect();
        let catalog = Catalog::new(tables);
        let knowledge: Vec<Known<'_>> = names
            .iter()
            .map(|n| Known {
                table: n,
                text: &long,
                shape: None,
            })
            .collect();
        let (text, used) = knowing(None, &knowledge).preamble_noticing(
            &catalog,
            "orders a b c",
            Budget::default(),
        );
        assert!(used.iter().all(|u| u.cut));
        assert_eq!(used.len(), 3, "three tables' worth at most");
        assert!(text.contains("(The rest was cut for size.)"));
        assert!(text.len() < KNOWLEDGE_TOTAL_BYTES + 10_000);
    }

    #[test]
    fn an_empty_text_or_none_says_nothing() {
        let orders = Name::new("sales", "orders");
        let knowledge = [Known {
            table: &orders,
            text: "  \n",
            shape: None,
        }];
        let (text, used) = knowing(Some(" "), &knowledge).preamble_noticing(
            &catalog(),
            "orders",
            Budget::default(),
        );
        assert_eq!(used, []);
        assert!(!text.contains("What people wrote"));
    }

    #[test]
    fn tools_need_reads_to_touch_the_database() {
        assert!(
            tools(false)
                .iter()
                .all(|t| t.name != "run_query" && !t.name.starts_with("explain"))
        );
        assert!(tools(true).iter().any(|t| t.name == "run_query"));
    }

    #[test]
    fn describe_finds_one_table_or_says_why_not() {
        let catalog = catalog();
        assert!(
            describe(&catalog, "orders")
                .unwrap()
                .starts_with("sales.orders")
        );
        assert!(describe(&catalog, "public.customers").is_ok());
        assert!(
            describe(&catalog, "customers")
                .unwrap_err()
                .contains("several schemas")
        );
        assert!(
            describe(&catalog, "nothing")
                .unwrap_err()
                .contains("find_tables")
        );
    }

    #[test]
    fn results_are_cut_to_size_and_say_what_was_withheld() {
        let columns = [Box::from("id"), Box::from("note")];
        let rows: Vec<Box<[Option<Box<str>>]>> = (0..2_000)
            .map(|i| vec![Some(Box::from(i.to_string())), None].into_boxed_slice())
            .collect();
        let text = result_text(&columns, &rows, true, &[Box::from("customers.email")]);
        assert!(text.starts_with("2000 rows (more not fetched)\nid\tnote\n0\tNULL\n"));
        assert!(text.contains("more rows not shown"));
        assert!(text.ends_with("Personal columns withheld: customers.email\n"));
        assert!(text.len() < RESULT_BYTES + 200);
        let long = "x".repeat(500);
        assert_eq!(cut(&long).chars().count(), CELL_CHARS + 1);
        assert_eq!(cut("a\tb\nc"), "a b c");
    }

    #[test]
    fn answers_split_into_words_and_sql() {
        let answer =
            "Two orders.\n```sql\nSELECT 1\n```\nThen:\n```python\nprint(1)\n```\n```\nSELECT 2";
        assert_eq!(
            parts(answer),
            vec![
                Part::Text("Two orders."),
                Part::Sql("SELECT 1"),
                Part::Text("Then:"),
                Part::Text("print(1)"),
                Part::Sql("SELECT 2"),
            ]
        );
        assert_eq!(parts("plain"), vec![Part::Text("plain")]);
    }

    #[test]
    fn links_to_places_become_buttons_and_others_stay_words() {
        let answer = "Something holds a lock.\n[Open Monitor](sequelizer:monitor)\nOr [see this](https://example.com) and [Run it](sequelizer:end-all).";
        assert_eq!(
            parts(answer),
            vec![
                Part::Text("Something holds a lock."),
                Part::Go(Place::Monitor),
                Part::Text("Or [see this](https://example.com) and"),
                Part::Text("Run it"),
                Part::Text("."),
            ]
        );
        // A link left open is only words.
        assert_eq!(
            parts("See [it](sequelizer:query"),
            vec![Part::Text("See [it](sequelizer:query")]
        );
    }

    #[test]
    fn the_brief_lists_the_screens_there_are() {
        let brief = Brief {
            engine: "PostgreSQL 17",
            database: "shop",
            on: Behind::Server,
            environment: None,
            reads: None,
            looking_at: &[],
            about: None,
            knowledge: &[],
            drafts_writes: false,
            unread: None,
        };
        let with = brief.preamble(&catalog(), "x", Budget::default());
        assert!(with.contains("sequelizer:<id>"));
        assert!(with.contains("- monitor:"));
        // Editing a statement is about the statement alone.
        let edit = brief.edit_preamble(&catalog(), "SELECT 1", "x", Budget::default());
        assert!(!edit.contains("sequelizer:"));
    }
}
