//! What the assistant is told at the start of every question, its tools,
//! and the tools that need only the catalog.
//!
//! The brief says which database it is, what the person is looking at, the
//! tables the question seems to need, and the rules: it never changes the
//! database, and it runs reads only when the connection allows it. The
//! rules are told so the model doesn't try; they are enforced elsewhere.

use std::fmt::Write as _;

use crate::card::Card;
use crate::place::{Place, write_places};
use crate::{Budget, Catalog, Name, Selection, Table, select};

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
            RUN_QUERY,
            EXPLAIN,
            EXPLAIN_ANALYZE,
        ]
    } else {
        &[DESCRIBE_TABLE, FIND_TABLES]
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

/// Everything the brief is written from.
#[derive(Debug, Clone, Copy)]
pub struct Brief<'a> {
    /// The engine and its version, as people say it: "PostgreSQL 16".
    pub engine: &'a str,
    pub database: &'a str,
    /// "production", "staging"…, when the connection says.
    pub environment: Option<&'a str>,
    /// `None`: the AI may not run anything here, only write SQL.
    pub reads: Option<Reads>,
    /// The "Looking at" tray: what the person is looking at, as label and
    /// text, already cut to what the connection's privacy allows.
    pub looking_at: &'a [(&'a str, &'a str)],
    /// Notes people confirmed about tables (Sequelizer's table memory).
    /// Those about the tables chosen go with them.
    pub memory: &'a [(&'a Name, &'a str)],
    /// The person may approve writes the AI drafts (INSERT, UPDATE,
    /// DELETE), each one, to run.
    pub drafts_writes: bool,
    /// The connection has Admin's pages to send the person to.
    pub admin: bool,
    /// Why the database's tables couldn't be read, if they couldn't: the
    /// model is told, rather than shown an empty catalog it would take
    /// for an empty database.
    pub unread: Option<&'a str>,
}

impl Brief<'_> {
    /// The system preamble for `question`: the rules, the tray, and the
    /// tables `question` seems to need from `catalog`, within `budget`.
    #[must_use]
    pub fn preamble(&self, catalog: &Catalog, question: &str, budget: Budget) -> String {
        self.preamble_noticing(catalog, question, budget).0
    }

    /// As [`Self::preamble`], with which of [`Self::memory`]'s notes went
    /// in, by their place in it.
    #[must_use]
    pub fn preamble_noticing(
        &self,
        catalog: &Catalog,
        question: &str,
        budget: Budget,
    ) -> (String, Vec<usize>) {
        let selection = select(catalog, question, budget);
        (self.write(catalog, &selection), self.noticed(&selection))
    }

    /// The notes about the chosen tables, by their place in the memory.
    fn noticed(&self, selection: &Selection<'_>) -> Vec<usize> {
        self.memory
            .iter()
            .enumerate()
            .filter(|(_, (name, _))| {
                selection
                    .tables
                    .iter()
                    .any(|table| table.name.schema == name.schema && table.name.table == name.table)
            })
            .map(|(at, _)| at)
            .collect()
    }

    /// The notes about the chosen tables, as lines for the model.
    fn write_memory(&self, text: &mut String, selection: &Selection<'_>) -> std::fmt::Result {
        let noticed = self.noticed(selection);
        if noticed.is_empty() {
            return Ok(());
        }
        text.push_str("\nNoted in this database's memory (confirmed by people; trust it over guesses, and say when you used it):\n");
        for (name, note) in noticed.iter().filter_map(|at| self.memory.get(*at)) {
            writeln!(text, "- {}.{}: {note}", name.schema, name.table)?;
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
        let selection = select(catalog, &wanted, budget);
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
                 - If what they ask isn't clear enough to write, ask one short question and give no SQL.\n",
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
        if !catalog.is_empty() {
            text.push_str("\nTables that may matter (from the catalog):\n");
            text.push_str(&selection.text);
        }
        self.write_memory(text, selection)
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
                    text.push_str("- Columns marked personal are left out or redacted from what you see; don't try to work around that.\n");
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
        write_places(text, self.admin)?;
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
        text.push_str("\nTables that may matter (from the catalog; row counts are estimates):\n");
        text.push_str(&selection.text);
        let rest = catalog.len().saturating_sub(selection.tables.len());
        if rest > 0 {
            writeln!(
                text,
                "\n{rest} other tables are not shown; find them with find_tables."
            )?;
        }
        self.write_memory(text, selection)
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
        .tables()
        .iter()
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
        if text.len() + line.len() + 1 > RESULT_BYTES {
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
    text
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

/// Words, split at each link to a place: `[Open it](sequelizer:admin/sessions)`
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
            environment: None,
            reads: None,
            looking_at: &[],
            memory: &[],
            drafts_writes: false,
            admin: false,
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
            environment: None,
            reads: None,
            looking_at: &tray,
            memory: &[],
            drafts_writes: false,
            admin: false,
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
            environment: Some("production"),
            reads: Some(Reads {
                rows: 50,
                timeout_secs: 30,
                withholds_personal: true,
            }),
            looking_at: &tray,
            memory: &[],
            drafts_writes: false,
            admin: false,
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

    #[test]
    fn memory_goes_with_the_tables_chosen_and_says_which() {
        let (orders, elsewhere) = (Name::new("sales", "orders"), Name::new("hr", "staff"));
        let memory = [
            (&elsewhere, "salaries are yearly"),
            (&orders, "status 9 means lost"),
        ];
        let brief = Brief {
            engine: "PostgreSQL 16",
            database: "shop",
            environment: None,
            reads: None,
            looking_at: &[],
            memory: &memory,
            drafts_writes: false,
            admin: false,
            unread: None,
        };
        let (text, noticed) = brief.preamble_noticing(&catalog(), "lost orders", Budget::default());
        assert_eq!(noticed, [1]);
        assert!(
            text.contains("- sales.orders: status 9 means lost"),
            "{text}"
        );
        assert!(!text.contains("salaries"));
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
        let answer = "Something holds a lock.\n[Open Sessions and locks](sequelizer:admin/sessions)\nOr [see this](https://example.com) and [Run it](sequelizer:admin/end-all).";
        assert_eq!(
            parts(answer),
            vec![
                Part::Text("Something holds a lock."),
                Part::Go(Place::Admin(crate::AdminPage::Sessions)),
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
    fn the_brief_lists_admin_pages_only_where_there_is_admin() {
        let brief = Brief {
            engine: "PostgreSQL 17",
            database: "shop",
            environment: None,
            reads: None,
            looking_at: &[],
            memory: &[],
            drafts_writes: false,
            admin: true,
            unread: None,
        };
        let with = brief.preamble(&catalog(), "x", Budget::default());
        assert!(with.contains("sequelizer:<id>"));
        assert!(with.contains("admin/sessions"));
        let without = Brief {
            admin: false,
            ..brief
        }
        .preamble(&catalog(), "x", Budget::default());
        assert!(!without.contains("admin/sessions"));
        // Editing a statement is about the statement alone.
        let edit = brief.edit_preamble(&catalog(), "SELECT 1", "x", Budget::default());
        assert!(!edit.contains("sequelizer:"));
    }
}
