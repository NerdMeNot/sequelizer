//! A table's DDL as a readable script, built from what the catalog says
//! (see [`crate::table`]), not by dumping: the table with its columns
//! lined up, then its constraints, indexes, triggers, comments, and
//! optionally its owner and grants, each a section the DDL tab can jump
//! to. Expressions, constraint and index definitions are the server's own
//! text, so the script runs as it reads.

use std::fmt::Write as _;
use std::ops::Range;

use sequelizer_context::TableKind;
use sequelizer_engine::{
    ColumnDefault, ConstraintKind, DdlOptions, DdlSection, Privileges, Script, TriggerState,
};

use crate::table::Table;

/// Keywords a name can't be without quotes: PostgreSQL's reserved ones,
/// and those reserved as a function or type name.
const RESERVED: &[&str] = &[
    "all",
    "analyse",
    "analyze",
    "and",
    "any",
    "array",
    "as",
    "asc",
    "asymmetric",
    "authorization",
    "binary",
    "both",
    "case",
    "cast",
    "check",
    "collate",
    "collation",
    "column",
    "concurrently",
    "constraint",
    "create",
    "cross",
    "current_catalog",
    "current_date",
    "current_role",
    "current_schema",
    "current_time",
    "current_timestamp",
    "current_user",
    "default",
    "deferrable",
    "desc",
    "distinct",
    "do",
    "else",
    "end",
    "except",
    "false",
    "fetch",
    "for",
    "foreign",
    "freeze",
    "from",
    "full",
    "grant",
    "group",
    "having",
    "ilike",
    "in",
    "initially",
    "inner",
    "intersect",
    "into",
    "is",
    "isnull",
    "join",
    "lateral",
    "leading",
    "left",
    "like",
    "limit",
    "localtime",
    "localtimestamp",
    "natural",
    "not",
    "notnull",
    "null",
    "offset",
    "on",
    "only",
    "or",
    "order",
    "outer",
    "overlaps",
    "placing",
    "primary",
    "references",
    "returning",
    "right",
    "select",
    "session_user",
    "similar",
    "some",
    "symmetric",
    "system_user",
    "table",
    "tablesample",
    "then",
    "to",
    "trailing",
    "true",
    "union",
    "unique",
    "user",
    "using",
    "variadic",
    "verbose",
    "when",
    "where",
    "window",
    "with",
];

/// `CREATE OR REPLACE VIEW` with the view's definition, to edit.
#[must_use]
pub fn replace_view(schema: &str, view: &str, definition: &str) -> String {
    let body = definition.trim().trim_end_matches(';').trim_end();
    format!(
        "CREATE OR REPLACE VIEW {}.{} AS\n{body};\n",
        name(schema),
        name(view)
    )
}

/// The statement that makes the materialized view.
#[must_use]
pub fn create_materialized_view(schema: &str, view: &str, definition: &str) -> String {
    let body = definition.trim().trim_end_matches(';').trim_end();
    format!(
        "CREATE MATERIALIZED VIEW {}.{} AS\n{body};\n",
        name(schema),
        name(view)
    )
}

/// Makes the view run with its reader's rights (PostgreSQL 15+).
#[must_use]
pub fn view_runs_as_reader(schema: &str, view: &str) -> String {
    format!(
        "ALTER VIEW {}.{} SET (security_invoker = on);\n",
        name(schema),
        name(view)
    )
}

/// Refreshes a materialized view; concurrently keeps it readable while it
/// runs, and needs a unique index.
#[must_use]
pub fn refresh(schema: &str, view: &str, concurrently: bool) -> String {
    format!(
        "REFRESH MATERIALIZED VIEW {}{}.{};\n",
        if concurrently { "CONCURRENTLY " } else { "" },
        name(schema),
        name(view)
    )
}

/// A function's signature as SQL: its name quoted as needed, then its
/// arguments as the catalog wrote them (`refund(order_id bigint)`).
fn routine(schema: &str, signature: &str) -> String {
    let (routine, arguments) = signature
        .find('(')
        .map_or((signature, ""), |at| signature.split_at(at));
    format!("{}.{}{arguments}", name(schema), name(routine))
}

/// Fixes the search path a function runs with, and takes it from PUBLIC
/// when `from_public`.
#[must_use]
pub fn secure_function(schema: &str, signature: &str, from_public: bool) -> String {
    let routine = routine(schema, signature);
    let path = format!(
        "ALTER FUNCTION {routine} SET search_path = pg_catalog, {};\n",
        name(schema)
    );
    if from_public {
        format!("{path}REVOKE EXECUTE ON FUNCTION {routine} FROM PUBLIC;\n")
    } else {
        path
    }
}

/// Widens a sequence's column to bigint, and the sequence with it.
#[must_use]
pub fn widen_to_bigint(schema: &str, table: &str, column: &str, sequence: &str) -> String {
    format!(
        "-- Rewrites {schema}.{table}, holding a lock that blocks reads and writes until it ends.\n\
         ALTER TABLE {}.{} ALTER COLUMN {} TYPE bigint;\n\
         ALTER SEQUENCE {}.{} AS bigint;\n",
        name(schema),
        name(table),
        name(column),
        name(schema),
        name(sequence)
    )
}

/// Drops a type.
#[must_use]
pub fn drop_type(schema: &str, type_name: &str) -> String {
    format!("DROP TYPE {}.{};\n", name(schema), name(type_name))
}

/// Builds an index again beside itself, without blocking writes: what an
/// unfinished one needs.
#[must_use]
pub fn build_index_again(schema: &str, index: &str) -> String {
    format!(
        "REINDEX INDEX CONCURRENTLY {}.{};",
        name(schema),
        name(index)
    )
}

/// The statement that drops index `schema.index` without blocking writes
/// to its table while it goes.
#[must_use]
pub fn drop_index(schema: &str, index: &str) -> String {
    format!("DROP INDEX CONCURRENTLY {}.{};", name(schema), name(index))
}

/// A name as SQL: bare when it reads the same bare (lower case, letters,
/// digits and underscores, not a reserved word), quoted otherwise.
#[must_use]
pub fn name(text: &str) -> String {
    let plain = text
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
        && text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !RESERVED.contains(&text);
    if plain {
        text.to_owned()
    } else {
        format!("\"{}\"", text.replace('"', "\"\""))
    }
}

/// Text as a literal: comments are the only text the script quotes.
fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// The statements that write `about` and each of `columns` (its name and
/// comment) as the comments of `schema.table`, one a statement.
#[must_use]
pub fn comment_on(
    (schema, table): (&str, &str),
    kind: TableKind,
    about: Option<&str>,
    columns: &[(Box<str>, String)],
) -> String {
    let qualified = format!("{}.{}", name(schema), name(table));
    let mut sql = String::new();
    let kind = match kind {
        TableKind::Table => "TABLE",
        TableKind::View => "VIEW",
        TableKind::Kept => "MATERIALIZED VIEW",
    };
    // Writing to a String can't fail.
    if let Some(about) = about {
        writeln!(
            sql,
            "COMMENT ON {kind} {qualified} IS\n  {};",
            literal(about)
        )
        .ok();
    }
    for (column, comment) in columns {
        let (column, comment) = (name(column), literal(comment));
        writeln!(
            sql,
            "COMMENT ON COLUMN {qualified}.{column} IS\n  {comment};"
        )
        .ok();
    }
    sql
}

/// Collects the script a section at a time, noting where each starts and
/// ends.
#[derive(Default)]
struct Writer {
    text: String,
    sections: Vec<(DdlSection, Range<usize>, usize)>,
    line: usize,
}

impl Writer {
    /// Adds a section of `statements`, each ending in a newline, after a
    /// blank line when it isn't the first. `items` is what the section
    /// counts (statements, or the table's columns); a section without
    /// statements is left out.
    fn section(&mut self, section: DdlSection, items: usize, statements: &[String]) {
        if statements.is_empty() {
            return;
        }
        if !self.text.is_empty() {
            self.text.push('\n');
            self.line += 1;
        }
        let start = self.line;
        for statement in statements {
            self.text.push_str(statement);
            self.line += statement.lines().count();
        }
        self.sections.push((section, start..self.line, items));
    }
}

/// The DDL that makes `table` again as `schema.table_name`.
#[must_use]
pub fn table_ddl(schema: &str, table_name: &str, table: &Table, options: DdlOptions) -> Script {
    let details = &table.details;
    let qualified = format!("{}.{}", name(schema), name(table_name));
    let mut out = Writer::default();
    out.section(
        DdlSection::Table,
        details.columns.len(),
        &[create_table(&qualified, table, options)],
    );
    if options.constraints {
        // NOT NULL is the column's; the rest are added by name.
        let lines: Vec<String> = details
            .constraints
            .iter()
            .filter(|c| c.kind != ConstraintKind::NotNull)
            .map(|c| {
                format!(
                    "ALTER TABLE {qualified} ADD CONSTRAINT {} {};\n",
                    name(&c.name),
                    c.definition
                )
            })
            .collect();
        out.section(DdlSection::Constraints, lines.len(), &lines);
    }
    if options.indexes {
        // Those behind a constraint come with it.
        let lines: Vec<String> = details
            .indexes
            .iter()
            .filter(|i| !i.constraint)
            .map(|i| {
                if options.if_not_exists {
                    format!(
                        "{};\n",
                        i.statement.replacen("INDEX ", "INDEX IF NOT EXISTS ", 1)
                    )
                } else {
                    format!("{};\n", i.statement)
                }
            })
            .collect();
        out.section(DdlSection::Indexes, lines.len(), &lines);
    }
    if options.triggers {
        let lines: Vec<String> = details
            .triggers
            .iter()
            .map(|t| trigger(&qualified, t))
            .collect();
        out.section(DdlSection::Triggers, lines.len(), &lines);
    }
    // Row security and policies change what every query sees: always in.
    let lines: Vec<String> = details
        .row_security
        .then(|| format!("ALTER TABLE {qualified} ENABLE ROW LEVEL SECURITY;\n"))
        .into_iter()
        .chain(details.policies.iter().map(|p| policy(&qualified, p)))
        .collect();
    out.section(DdlSection::Policies, lines.len(), &lines);
    if options.comments {
        let lines = comments(&qualified, details);
        out.section(DdlSection::Comments, lines.len(), &lines);
    }
    if options.grants {
        let lines = grants(&qualified, details);
        out.section(DdlSection::Grants, lines.len(), &lines);
    }
    let exists = if options.if_not_exists {
        "IF NOT EXISTS "
    } else {
        ""
    };
    let lines = partitions(&qualified, details, exists);
    out.section(DdlSection::Partitions, lines.len(), &lines);
    Script {
        text: out.text,
        sections: out.sections,
    }
}

/// `CREATE TABLE`, its columns lined up, after a heading and the table's
/// comment.
fn create_table(qualified: &str, table: &Table, options: DdlOptions) -> String {
    let details = &table.details;
    // Writing to a String can't fail, so each write's result is dropped.
    let mut create = format!("-- Table: {qualified}\n");
    for line in details.about.comment.iter().flat_map(|c| c.lines()) {
        writeln!(create, "-- {line}").ok();
    }
    let unlogged = if table.shapes.unlogged {
        "UNLOGGED "
    } else {
        ""
    };
    let exists = if options.if_not_exists {
        "IF NOT EXISTS "
    } else {
        ""
    };
    writeln!(create, "CREATE {unlogged}TABLE {exists}{qualified} (").ok();
    let names: Vec<String> = details.columns.iter().map(|c| name(&c.name)).collect();
    let name_width = names.iter().map(|n| n.chars().count()).max().unwrap_or(0);
    let type_width = details
        .columns
        .iter()
        .map(|c| c.type_name.chars().count())
        .max()
        .unwrap_or(0);
    let last = details.columns.len().saturating_sub(1);
    for (at, (column, column_name)) in details.columns.iter().zip(&names).enumerate() {
        let collation = table
            .shapes
            .collations
            .get(at)
            .and_then(Option::as_ref)
            .map(|c| format!("COLLATE {}", name(c)));
        let identity = matches!(column.default, Some(ColumnDefault::Identity { .. }));
        let not_null = (!column.nullable && !identity).then(|| "NOT NULL".to_owned());
        let default = column.default.as_ref().map(|default| match default {
            ColumnDefault::Expression(e) => format!("DEFAULT {e}"),
            ColumnDefault::Identity { always: true } => "GENERATED ALWAYS AS IDENTITY".to_owned(),
            ColumnDefault::Identity { always: false } => {
                "GENERATED BY DEFAULT AS IDENTITY".to_owned()
            }
            ColumnDefault::Generated { expression, stored } => {
                let kept = if *stored { "STORED" } else { "VIRTUAL" };
                format!("GENERATED ALWAYS AS ({expression}) {kept}")
            }
        });
        let rest: Vec<String> = [collation, not_null, default]
            .into_iter()
            .flatten()
            .collect();
        let comma = if at == last { "" } else { "," };
        let line = format!(
            "    {column_name:<name_width$}  {:<type_width$}  {}",
            column.type_name,
            rest.join(" ")
        );
        writeln!(create, "{}{comma}", line.trim_end()).ok();
    }
    create.push(')');
    if let Some(key) = &table.shapes.partition_key {
        write!(create, " PARTITION BY {key}").ok();
    }
    if let Some(with) = &table.shapes.options {
        write!(create, " WITH ({with})").ok();
    }
    create.push_str(";\n");
    create
}

/// `FOR VALUES FROM (…) TO (…)`, or `DEFAULT` on its own.
fn values(holds: &str) -> String {
    if holds == "DEFAULT" {
        holds.to_owned()
    } else {
        format!("FOR VALUES {holds}")
    }
}

/// The table's partitions; or, for one, the statement that puts it in its
/// place. They come after the rest: a new partition takes the table's keys
/// and indexes, and one put in its place must have its own already.
fn partitions(
    qualified: &str,
    details: &sequelizer_engine::TableDetails,
    exists: &str,
) -> Vec<String> {
    let split = details.partitions.iter().flat_map(|all| &all.parts);
    let made = split.filter_map(|part| {
        let made = format!(
            "CREATE TABLE {exists}{}.{} PARTITION OF {qualified}\n    {}",
            name(part.schema.as_deref()?),
            name(&part.name),
            values(&part.holds)
        );
        Some(match &part.by {
            Some(by) => format!(
                "-- Split again: its own DDL has its partitions.\n{made} PARTITION BY {by};\n"
            ),
            None => format!("{made};\n"),
        })
    });
    let placed = details.part_of.iter().map(|whole| {
        format!(
            "ALTER TABLE {}.{} ATTACH PARTITION {qualified}\n    {};\n",
            name(&whole.schema),
            name(&whole.name),
            values(&whole.holds)
        )
    });
    made.chain(placed).collect()
}

/// The statements that put the trigger in place of the one there is, with
/// the function it calls where that has a text, to edit.
#[must_use]
pub fn replace_trigger(schema: &str, found: &sequelizer_engine::TriggerDetails) -> String {
    let on = format!("{}.{}", name(schema), name(&found.on));
    let made = trigger(&on, &found.trigger);
    // Only a plain one can be replaced where it stands; putting it back
    // turns it on, so its state follows it.
    let made = match made.strip_prefix("CREATE TRIGGER ") {
        Some(rest) => format!("CREATE OR REPLACE TRIGGER {rest}"),
        None => format!(
            "DROP TRIGGER {} ON {on};\n{made}",
            name(&found.trigger.name)
        ),
    };
    match &found.runs {
        Some(function) => format!("{made}\n{};\n", function.trim_end()),
        None => made,
    }
}

/// The trigger, and its state when it isn't simply enabled.
fn trigger(qualified: &str, trigger: &sequelizer_engine::Trigger) -> String {
    let state = match trigger.state {
        TriggerState::Enabled => return format!("{};\n", trigger.statement),
        TriggerState::Disabled => "DISABLE",
        TriggerState::Replica => "ENABLE REPLICA",
        TriggerState::Always => "ENABLE ALWAYS",
    };
    format!(
        "{};\nALTER TABLE {qualified} {state} TRIGGER {};\n",
        trigger.statement,
        name(&trigger.name)
    )
}

fn policy(qualified: &str, policy: &sequelizer_engine::Policy) -> String {
    let kind = if policy.permissive {
        ""
    } else {
        " AS RESTRICTIVE"
    };
    let roles: Vec<String> = policy
        .roles
        .iter()
        .map(|r| {
            if &**r == "public" {
                "PUBLIC".to_owned()
            } else {
                name(r)
            }
        })
        .collect();
    let using = policy
        .using
        .as_ref()
        .map_or_default(|e| format!("\n    USING ({e})"));
    let check = policy
        .check
        .as_ref()
        .map_or_default(|e| format!("\n    WITH CHECK ({e})"));
    format!(
        "CREATE POLICY {} ON {qualified}{kind}\n    FOR {} TO {}{using}{check};\n",
        name(&policy.name),
        policy.command,
        roles.join(", ")
    )
}

fn comments(qualified: &str, details: &sequelizer_engine::TableDetails) -> Vec<String> {
    let table = details
        .about
        .comment
        .iter()
        .map(|c| format!("COMMENT ON TABLE {qualified} IS {};\n", literal(c)));
    let columns = details.columns.iter().filter_map(|c| {
        c.comment.as_ref().map(|comment| {
            format!(
                "COMMENT ON COLUMN {qualified}.{} IS {};\n",
                name(&c.name),
                literal(comment)
            )
        })
    });
    table.chain(columns).collect()
}

/// The owner, and every grant but the owner's own, which comes with owning.
fn grants(qualified: &str, details: &sequelizer_engine::TableDetails) -> Vec<String> {
    let owner = format!(
        "ALTER TABLE {qualified} OWNER TO {};\n",
        name(&details.about.owner)
    );
    let grants = details.grants.iter().filter(|g| !g.owner).map(|g| {
        let privileges: Vec<&str> = [
            (Privileges::SELECT, "SELECT"),
            (Privileges::INSERT, "INSERT"),
            (Privileges::UPDATE, "UPDATE"),
            (Privileges::DELETE, "DELETE"),
            (Privileges::TRUNCATE, "TRUNCATE"),
            (Privileges::REFERENCES, "REFERENCES"),
            (Privileges::TRIGGER, "TRIGGER"),
        ]
        .into_iter()
        .filter(|(p, _)| g.privileges.has(*p))
        .map(|(_, word)| word)
        .collect();
        let grantee = if &*g.role == "PUBLIC" {
            "PUBLIC".to_owned()
        } else {
            name(&g.role)
        };
        format!(
            "GRANT {} ON {qualified} TO {grantee};\n",
            privileges.join(", ")
        )
    });
    std::iter::once(owner).chain(grants).collect()
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::{About, Grant, Privileges, Shape, TableDetails};

    use super::{grants, name};

    /// A server test can't grant to PUBLIC: every other test's logins
    /// would see the table.
    #[test]
    fn drafted_statements_name_their_objects_as_sql() {
        assert_eq!(
            super::replace_view("shop", "Paid", " SELECT 1;"),
            "CREATE OR REPLACE VIEW shop.\"Paid\" AS\nSELECT 1;\n"
        );
        assert_eq!(
            super::view_runs_as_reader("shop", "paid"),
            "ALTER VIEW shop.paid SET (security_invoker = on);\n"
        );
        assert_eq!(
            super::refresh("shop", "daily", true),
            "REFRESH MATERIALIZED VIEW CONCURRENTLY shop.daily;\n"
        );
        assert_eq!(
            super::refresh("shop", "daily", false),
            "REFRESH MATERIALIZED VIEW shop.daily;\n"
        );
        assert_eq!(
            super::secure_function("shop", "Refund(order_id bigint)", true),
            "ALTER FUNCTION shop.\"Refund\"(order_id bigint) SET search_path = pg_catalog, shop;\n\
             REVOKE EXECUTE ON FUNCTION shop.\"Refund\"(order_id bigint) FROM PUBLIC;\n"
        );
        assert_eq!(
            super::secure_function("shop", "twice(n integer)", false),
            "ALTER FUNCTION shop.twice(n integer) SET search_path = pg_catalog, shop;\n"
        );
        assert_eq!(
            super::widen_to_bigint("shop", "events", "id", "events_id_seq"),
            "-- Rewrites shop.events, holding a lock that blocks reads and writes until it ends.\n\
             ALTER TABLE shop.events ALTER COLUMN id TYPE bigint;\n\
             ALTER SEQUENCE shop.events_id_seq AS bigint;\n"
        );
        assert_eq!(
            super::drop_type("shop", "user"),
            "DROP TYPE shop.\"user\";\n"
        );
    }

    #[test]
    fn an_index_is_dropped_concurrently_by_its_quoted_name() {
        assert_eq!(
            super::drop_index("shop", "orders_status_idx"),
            "DROP INDEX CONCURRENTLY shop.orders_status_idx;"
        );
        assert_eq!(
            super::drop_index("Sales", "by \"day\""),
            "DROP INDEX CONCURRENTLY \"Sales\".\"by \"\"day\"\"\";"
        );
    }

    #[test]
    fn public_is_granted_to_by_its_keyword_and_the_owner_by_owning() {
        let grant = |role: &str, privileges, owner| Grant {
            role: role.into(),
            privileges,
            owner,
            logins: Vec::new(),
        };
        let details = TableDetails {
            about: About {
                owner: "App Owner".into(),
                comment: None,
                shape: Shape::Plain,
                rows: None,
                heap_bytes: 0,
                index_bytes: 0,
                toast_bytes: 0,
                stats_since: None,
                dead_rows: None,
                live_rows: None,
                vacuumed: None,
                analyzed: None,
                tablespace: None,
            },
            columns: Vec::new(),
            constraints: Vec::new(),
            indexes: Vec::new(),
            points_to: Vec::new(),
            pointed_from: Vec::new(),
            triggers: Vec::new(),
            row_security: false,
            writes: sequelizer_engine::Writes::default(),
            policies: Vec::new(),
            grants: vec![
                grant("PUBLIC", Privileges::SELECT, false),
                grant(
                    "reader",
                    Privileges::SELECT.with(Privileges::REFERENCES),
                    false,
                ),
                grant(
                    "App Owner",
                    Privileges::SELECT.with(Privileges::DELETE),
                    true,
                ),
            ],
            depends_on: Vec::new(),
            used_by: Vec::new(),
            partitions: None,
            part_of: None,
        };
        assert_eq!(
            grants("s.t", &details).concat(),
            "ALTER TABLE s.t OWNER TO \"App Owner\";\n\
             GRANT SELECT ON s.t TO PUBLIC;\n\
             GRANT SELECT, REFERENCES ON s.t TO reader;\n"
        );
    }

    #[test]
    fn a_name_is_quoted_only_when_it_must_be() {
        assert_eq!(name("orders"), "orders");
        assert_eq!(name("_x1"), "_x1");
        assert_eq!(name("Orders"), "\"Orders\"");
        assert_eq!(name("order"), "\"order\"");
        assert_eq!(name("user"), "\"user\"");
        assert_eq!(name("1st"), "\"1st\"");
        assert_eq!(name("we\"ird"), "\"we\"\"ird\"");
        assert_eq!(name("ünï"), "\"ünï\"");
        assert_eq!(name(""), "\"\"");
    }
}
