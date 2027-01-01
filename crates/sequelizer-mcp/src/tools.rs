//! What another AI app may ask for. Each says which database it is about,
//! by the name `list_databases` gives.

use sequelizer_engine::json::quoted;

/// One tool: its name, what it is called for a person, what it does, and
/// its arguments, all text, with what each is for.
#[derive(Debug)]
pub struct Tool {
    pub name: &'static str,
    title: &'static str,
    does: &'static str,
    arguments: &'static [(&'static str, &'static str)],
    /// It puts something in front of the person; the rest only read.
    shows: bool,
}

pub const LIST_DATABASES: &str = "list_databases";
pub const FIND_TABLES: &str = "find_tables";
pub const DESCRIBE_TABLE: &str = "describe_table";
pub const RUN_QUERY: &str = "run_query";
pub const EXPLAIN: &str = "explain";
pub const OPEN_IN_QUERY: &str = "open_in_query";

const DATABASE: (&str, &str) = (
    "database",
    "The database, by the name list_databases gives: shop · local",
);

/// Every tool, in the order they are listed.
pub const ALL: [Tool; 6] = [
    Tool {
        name: LIST_DATABASES,
        title: "List databases",
        does: "The databases the person shares with you: each one's name, its engine and SQL \
               dialect, and whether you may run reads on it or only see its tables. Call it first.",
        arguments: &[],
        shows: false,
    },
    Tool {
        name: FIND_TABLES,
        title: "Find tables",
        does: "Tables of one database whose names, columns or comments match some words, best \
               first. Runs nothing on the database.",
        arguments: &[
            DATABASE,
            ("words", "A few words describing what you are looking for"),
        ],
        shows: false,
    },
    Tool {
        name: DESCRIBE_TABLE,
        title: "Describe a table",
        does: "One table or view: its columns, types, keys, comments and row estimate, and what \
               the person's team wrote down about it, such as what a code stands for or which \
               unit a column is in. Runs nothing on the database.",
        arguments: &[
            DATABASE,
            (
                "table",
                "The table's name, schema-qualified (sales.orders) or bare when only one schema \
                 has it",
            ),
        ],
        shows: false,
    },
    Tool {
        name: RUN_QUERY,
        title: "Run a query",
        does: "Runs one SELECT, read-only, with a timeout, and returns at most 500 rows as text. \
               Prefer aggregates and LIMIT to listing many rows. Anything that writes is refused: \
               use open_in_query for that.",
        arguments: &[
            DATABASE,
            ("sql", "One SELECT statement, in the database's own dialect"),
        ],
        shows: false,
    },
    Tool {
        name: EXPLAIN,
        title: "Explain a query",
        does: "The database's plan for one SELECT, without running it: which indexes and joins it \
               would use, and its estimates.",
        arguments: &[
            DATABASE,
            ("sql", "One SELECT statement, in the database's own dialect"),
        ],
        shows: false,
    },
    Tool {
        name: OPEN_IN_QUERY,
        title: "Open in Query",
        does: "Puts SQL in front of the person in Sequelizer, not run, for them to read and run \
               themselves. For changes, for databases you can't run reads on, or when they ask to \
               see a query. You are not told what came of it.",
        arguments: &[DATABASE, ("sql", "The SQL, one statement or several")],
        shows: true,
    },
];

/// The tools as the protocol lists them, without the brackets.
pub(crate) fn listed() -> String {
    ALL.iter().map(Tool::json).collect::<Vec<_>>().join(",")
}

impl Tool {
    fn json(&self) -> String {
        let properties: Vec<String> = self
            .arguments
            .iter()
            .map(|(name, what)| {
                format!(
                    "{}:{{\"type\":\"string\",\"description\":{}}}",
                    quoted(name),
                    quoted(what)
                )
            })
            .collect();
        let required: Vec<String> = self
            .arguments
            .iter()
            .map(|(name, _)| quoted(name))
            .collect();
        let hints = if self.shows {
            "\"readOnlyHint\":false,\"destructiveHint\":false"
        } else {
            "\"readOnlyHint\":true"
        };
        format!(
            "{{\"name\":{},\"title\":{},\"description\":{},\"inputSchema\":{{\"type\":\"object\",\
             \"properties\":{{{}}},\"required\":[{}],\"additionalProperties\":false}},\
             \"annotations\":{{{hints}}}}}",
            quoted(self.name),
            quoted(self.title),
            quoted(self.does),
            properties.join(","),
            required.join(","),
        )
    }
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::json::{self, Value};

    use super::*;

    #[test]
    fn every_tool_is_listed_with_its_arguments() {
        let all = json::read(&format!("[{}]", listed())).unwrap();
        assert_eq!(all.list().len(), ALL.len());
        for (told, tool) in all.list().iter().zip(&ALL) {
            assert_eq!(told.get("name").and_then(Value::text), Some(tool.name));
            let schema = told.get("inputSchema").unwrap();
            let required = schema.get("required").unwrap().list();
            assert_eq!(required.len(), tool.arguments.len());
            for (name, _) in tool.arguments {
                assert!(schema.get("properties").unwrap().get(name).is_some());
            }
            // Text broken over lines here isn't broken, or spaced, there.
            assert!(!tool.does.contains("  ") && !tool.does.contains('\n'));
        }
    }

    #[test]
    fn only_putting_sql_before_the_person_does_more_than_read() {
        let more: Vec<_> = ALL.iter().filter(|t| t.shows).map(|t| t.name).collect();
        assert_eq!(more, [OPEN_IN_QUERY]);
    }
}
