//! A table's keys, rules, indexes and triggers, from the server's lists.

use sequelizer_engine::rows::{KeyColumn, RowKey};
use sequelizer_engine::{
    ColumnDefault, ColumnDetail, Constraint, ConstraintKind, Distinct, Fires, Index, IndexKind,
    Reference, Trigger, TriggerState,
};

use crate::MAIN;
use crate::line::Row;
use crate::lists::{number, owned, text};
use crate::sql::{Holds, literal, plain_name, plain_table};

/// A type without the width numbers were once shown at: `int(11)`. A
/// `tinyint(1)` is how people say yes or no.
pub fn plain_type(said: &str) -> Box<str> {
    let (Some((base, rest)), false) = (said.split_once('('), said.contains("zerofill")) else {
        return said.into();
    };
    let is_whole = matches!(
        base,
        "tinyint" | "smallint" | "mediumint" | "int" | "bigint" | "year"
    );
    match rest.split_once(')') {
        Some((width, after)) if is_whole && (base, width) != ("tinyint", "1") => {
            format!("{base}{after}").into()
        }
        _ => said.into(),
    }
}

/// The columns a list of a table's columns is read by.
pub const COLUMNS: [&str; 9] = [
    "COLUMN_NAME",
    "COLUMN_TYPE",
    "IS_NULLABLE",
    "COLUMN_DEFAULT",
    "EXTRA",
    "GENERATION_EXPRESSION",
    "PRIVILEGES",
    "COLUMN_COMMENT",
    "ORDINAL_POSITION",
];

/// `is_json` says which are JSON under another name. `quotes`: the server
/// writes a default as SQL, where others give its bare text.
pub fn column(row: &Row, is_json: bool, quotes: bool) -> ColumnDetail {
    let extra = text(row, 4);
    let has = |word: &str| {
        extra
            .to_ascii_uppercase()
            .split(' ')
            .any(|said| said == word)
    };
    let may = |what: &str| text(row, 6).split(',').any(|one| one.trim() == what);
    let type_name = if is_json {
        "json".into()
    } else {
        plain_type(text(row, 1))
    };
    let default = || {
        let said = owned(row, 3).filter(|said| !said.eq_ignore_ascii_case("NULL"))?;
        let is_sql = quotes || has("DEFAULT_GENERATED") || Holds::of(&type_name) == Holds::Exact;
        let said = if is_sql { said } else { literal(&said).into() };
        // `on update CURRENT_TIMESTAMP` is as much of what fills it.
        let again = extra.to_ascii_lowercase().find("on update ");
        Some(match again.and_then(|at| extra.get(at + 10..)) {
            Some(again) => format!("{said} ON UPDATE {}", again.trim()).into(),
            None => said,
        })
    };
    ColumnDetail {
        name: text(row, 0).into(),
        nullable: text(row, 2) == "YES",
        default: if has("GENERATED") {
            Some(ColumnDefault::Generated {
                expression: owned(row, 5).unwrap_or_default(),
                stored: has("STORED"),
            })
        } else if has("AUTO_INCREMENT") {
            Some(ColumnDefault::Identity { always: false })
        } else {
            default().map(ColumnDefault::Expression)
        },
        comment: owned(row, 7).filter(|comment| !comment.is_empty()),
        null_fraction: None,
        distinct: None,
        readable: may("select"),
        updatable: may("update"),
        type_name,
    }
}

/// What indexes are read by. `EXPRESSION` is only `MySQL`'s: the last is
/// put in its place where there is none.
pub const INDEXES: [&str; 9] = [
    "INDEX_NAME",
    "SEQ_IN_INDEX",
    "COLUMN_NAME",
    "COLLATION",
    "SUB_PART",
    "NON_UNIQUE",
    "INDEX_TYPE",
    "CARDINALITY",
    "EXPRESSION",
];

/// An index as the server lists it.
#[derive(Debug, Clone)]
pub struct Listed {
    pub name: Box<str>,
    pub is_unique: bool,
    pub way: Box<str>,
    /// Each column as written in it; `None` for its name where it is
    /// worked out.
    pub parts: Vec<(Option<Box<str>>, String)>,
    /// How many different values its first column has.
    pub distinct: Option<f64>,
    /// Every column is in it whole.
    pub is_whole: bool,
}

/// From rows of [`INDEXES`], in any order.
pub fn listed(mut rows: Vec<Row>) -> Vec<Listed> {
    rows.sort_by(|a, b| {
        let key = |row: &Row| {
            let name = text(row, 0);
            (name != "PRIMARY", name.to_owned(), number::<u32>(row, 1))
        };
        key(a).cmp(&key(b))
    });
    let mut indexes: Vec<Listed> = Vec::new();
    for row in &rows {
        if indexes
            .last()
            .is_none_or(|index| *index.name != *text(row, 0))
        {
            indexes.push(Listed {
                name: text(row, 0).into(),
                is_unique: text(row, 5) == "0",
                way: text(row, 6).into(),
                parts: Vec::new(),
                distinct: number(row, 7),
                is_whole: true,
            });
        }
        let Some(index) = indexes.last_mut() else {
            continue;
        };
        let column = owned(row, 2);
        let mut part = match (&column, text(row, 8)) {
            (Some(column), _) => plain_name(column),
            (None, said) => format!("({said})"),
        };
        // A spatial index says it keeps the first 32 bytes, which nobody
        // may write.
        if let Some(first) = owned(row, 4).filter(|_| &*index.way != "SPATIAL") {
            index.is_whole = false;
            part = format!("{part}({first})");
        }
        if text(row, 3) == "D" {
            part.push_str(" DESC");
        }
        index.parts.push((column, part));
    }
    indexes
}

impl Listed {
    /// The columns it is made of, up to the first that is worked out.
    pub fn columns(&self) -> Vec<Box<str>> {
        self.parts
            .iter()
            .map_while(|(column, _)| column.clone())
            .collect()
    }

    fn written(&self) -> String {
        let parts: Vec<&str> = self.parts.iter().map(|(_, part)| &**part).collect();
        format!("({})", parts.join(", "))
    }

    /// The statement that makes it on `table`.
    pub fn statement(&self, table: &str) -> String {
        let kind = match (&*self.way, self.is_unique) {
            ("FULLTEXT", _) => "FULLTEXT ",
            ("SPATIAL", _) => "SPATIAL ",
            (_, true) => "UNIQUE ",
            _ => "",
        };
        format!(
            "CREATE {kind}INDEX {} ON {} {}",
            plain_name(&self.name),
            plain_table(MAIN, table),
            self.written()
        )
    }

    pub fn index(&self, table: &str) -> Index {
        let is_key = &*self.name == "PRIMARY";
        Index {
            name: self.name.clone(),
            definition: format!("{} {}", self.way.to_lowercase(), self.written()).into(),
            statement: if is_key {
                format!(
                    "ALTER TABLE {} ADD PRIMARY KEY {}",
                    plain_table(MAIN, table),
                    self.written()
                )
                .into()
            } else {
                self.statement(table).into()
            },
            kind: match (is_key, self.is_unique) {
                (true, _) => IndexKind::Primary,
                (_, true) => IndexKind::Unique,
                _ => IndexKind::Plain,
            },
            constraint: is_key,
            valid: true,
            bytes: 0,
            scans: None,
            last_used: None,
        }
    }
}

/// What foreign keys are read by: a row for each pair of columns.
pub const POINTS: [&str; 9] = [
    "k.CONSTRAINT_NAME",
    "k.TABLE_NAME",
    "k.COLUMN_NAME",
    "k.REFERENCED_TABLE_SCHEMA = DATABASE()",
    "k.REFERENCED_TABLE_SCHEMA",
    "k.REFERENCED_TABLE_NAME",
    "k.REFERENCED_COLUMN_NAME",
    "k.ORDINAL_POSITION",
    "CONCAT(r.UPDATE_RULE, '/', r.DELETE_RULE)",
];

/// The foreign keys at `tables` (a condition on `k`).
pub fn points_from(tables: &str) -> String {
    format!(
        "FROM information_schema.KEY_COLUMN_USAGE k \
         JOIN information_schema.REFERENTIAL_CONSTRAINTS r \
           ON r.CONSTRAINT_SCHEMA = k.CONSTRAINT_SCHEMA AND r.TABLE_NAME = k.TABLE_NAME \
           AND r.CONSTRAINT_NAME = k.CONSTRAINT_NAME \
         WHERE k.TABLE_SCHEMA = DATABASE() AND k.CONSTRAINT_SCHEMA = DATABASE() \
         AND k.REFERENCED_TABLE_NAME IS NOT NULL {tables}"
    )
}

/// One foreign key.
#[derive(Debug, Clone)]
pub struct Points {
    pub name: Box<str>,
    pub table: Box<str>,
    /// [`MAIN`], or another database.
    pub schema: Box<str>,
    pub to: Box<str>,
    pub columns: Vec<Box<str>>,
    pub their_columns: Vec<Box<str>>,
    rules: Box<str>,
}

pub fn points(mut rows: Vec<Row>) -> Vec<Points> {
    rows.sort_by(|a, b| {
        let key = |row: &Row| {
            let of = (text(row, 1).to_owned(), text(row, 0).to_owned());
            (of, number::<u32>(row, 7))
        };
        key(a).cmp(&key(b))
    });
    let mut points: Vec<Points> = Vec::new();
    for row in &rows {
        let is_same = |last: &Points| *last.name == *text(row, 0) && *last.table == *text(row, 1);
        if !points.last().is_some_and(is_same) {
            points.push(Points {
                name: text(row, 0).into(),
                table: text(row, 1).into(),
                schema: if text(row, 3) == "1" {
                    MAIN.into()
                } else {
                    text(row, 4).into()
                },
                to: text(row, 5).into(),
                columns: Vec::new(),
                their_columns: Vec::new(),
                rules: text(row, 8).into(),
            });
        }
        if let Some(last) = points.last_mut() {
            last.columns.push(text(row, 2).into());
            last.their_columns.push(text(row, 6).into());
        }
    }
    points
}

fn in_brackets(columns: &[Box<str>]) -> String {
    let columns: Vec<String> = columns.iter().map(|column| plain_name(column)).collect();
    format!("({})", columns.join(", "))
}

impl Points {
    /// As seen from the table it is of.
    pub fn as_seen_here(&self) -> Reference {
        // Both ends are shown apart from each other: each has its own copy.
        Reference {
            constraint: self.name.clone(),
            table: plain_table(&self.schema, &self.to).into(),
            other_schema: self.schema.clone(),
            other_name: self.to.clone(),
            columns: self.columns.clone(),
            other_columns: self.their_columns.clone(),
            // InnoDB makes an index for one that has none.
            indexed: true,
        }
    }

    /// As seen from the table it points to.
    pub fn as_seen_there(&self) -> Reference {
        Reference {
            constraint: self.name.clone(),
            table: plain_name(&self.table).into(),
            other_schema: MAIN.into(),
            other_name: self.table.clone(),
            columns: self.their_columns.clone(),
            other_columns: self.columns.clone(),
            indexed: true,
        }
    }

    fn constraint(&self) -> Constraint {
        let rule = |on: &str, rule: &str| match rule {
            // What it does unsaid; RESTRICT is the same here.
            "NO ACTION" | "RESTRICT" | "" => String::new(),
            rule => format!(" ON {on} {rule}"),
        };
        let (update, delete) = self.rules.split_once('/').unwrap_or_default();
        Constraint {
            name: self.name.clone(),
            kind: ConstraintKind::ForeignKey,
            definition: format!(
                "FOREIGN KEY {} REFERENCES {} {}{}{}",
                in_brackets(&self.columns),
                plain_table(&self.schema, &self.to),
                in_brackets(&self.their_columns),
                rule("DELETE", delete),
                rule("UPDATE", update)
            )
            .into(),
        }
    }
}

/// A table's rules in the order people read them.
pub fn constraints(indexes: &[Listed], points: &[Points], checks: &[Row]) -> Vec<Constraint> {
    let keys = indexes.iter().filter(|index| index.is_unique).map(|index| {
        let (kind, words) = if &*index.name == "PRIMARY" {
            (ConstraintKind::PrimaryKey, "PRIMARY KEY")
        } else {
            (ConstraintKind::Unique, "UNIQUE")
        };
        Constraint {
            name: index.name.clone(),
            kind,
            definition: format!("{words} {}", index.written()).into(),
        }
    });
    let checks = checks.iter().map(|row| {
        let clause = text(row, 1);
        Constraint {
            name: text(row, 0).into(),
            kind: ConstraintKind::Check,
            definition: if clause.starts_with('(') {
                format!("CHECK {clause}").into()
            } else {
                format!("CHECK ({clause})").into()
            },
        }
    });
    keys.chain(points.iter().map(Points::constraint))
        .chain(checks)
        .collect()
}

/// How a table's rows are told apart: by its primary key, else by a
/// unique one that is never missing. `None` where neither will do.
pub fn row_key(indexes: &[Listed], columns: &[ColumnDetail]) -> Option<RowKey> {
    let of = |index: &Listed| {
        let whole = index.is_unique && index.is_whole;
        let columns: Option<Vec<KeyColumn>> = index
            .parts
            .iter()
            .map(|(name, _)| {
                let name = name.as_deref()?;
                let column = columns.iter().find(|column| *column.name == *name)?;
                // One that is only near what is shown is never found by it.
                let is_told = Holds::of(&column.type_name) != Holds::Near;
                (!column.nullable && is_told).then(|| KeyColumn {
                    // The key travels with every page of the table.
                    name: column.name.clone(),
                    type_name: column.type_name.clone(),
                })
            })
            .collect();
        columns
            .filter(|columns| whole && !columns.is_empty())
            .map(|columns| RowKey { columns })
    };
    // The primary key is first.
    indexes.iter().find_map(of)
}

/// Says of each column that starts an index how many values it has.
pub fn count_values(columns: &mut [ColumnDetail], indexes: &[Listed]) {
    for column in columns {
        column.distinct = indexes
            .iter()
            .filter(|index| index.is_whole)
            .find(|index| {
                let first = index.parts.first().and_then(|(name, _)| name.as_deref());
                first == Some(&*column.name)
            })
            .and_then(|index| match index.parts.len() {
                1 if index.is_unique => Some(Distinct::Share(1.0)),
                _ => index.distinct.filter(|n| *n > 0.0).map(Distinct::Count),
            });
    }
}

/// What triggers are read by.
pub const TRIGGERS: [&str; 6] = [
    "TRIGGER_NAME",
    "ACTION_TIMING",
    "EVENT_MANIPULATION",
    "EVENT_OBJECT_TABLE",
    "ACTION_STATEMENT",
    "ACTION_ORDER",
];

pub fn trigger(row: &Row) -> Trigger {
    let (name, when, on) = (text(row, 0), text(row, 1), text(row, 2));
    Trigger {
        name: name.into(),
        when: format!("{when} {on}, each row").into(),
        fires: Fires {
            insert: on == "INSERT",
            update: (on == "UPDATE").then(Box::default),
            delete: on == "DELETE",
        },
        calls: "its own statements".into(),
        state: TriggerState::Enabled,
        statement: format!(
            "CREATE TRIGGER {} {when} {on} ON {} FOR EACH ROW\n{}",
            plain_name(name),
            plain_name(text(row, 3)),
            text(row, 4)
        )
        .into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(cells: &[&str]) -> Row {
        cells
            .iter()
            .map(|cell| (*cell != "-").then(|| Box::from(*cell)))
            .collect()
    }

    #[test]
    fn a_type_is_said_without_its_old_width() {
        for (said, plain) in [
            ("int(11)", "int"),
            ("bigint(20) unsigned", "bigint unsigned"),
            ("tinyint(1)", "tinyint(1)"),
            ("tinyint(4)", "tinyint"),
            ("int(5) unsigned zerofill", "int(5) unsigned zerofill"),
            ("varchar(20)", "varchar(20)"),
            ("enum('int(1)','b')", "enum('int(1)','b')"),
        ] {
            assert_eq!(&*plain_type(said), plain);
        }
    }

    #[test]
    fn defaults_are_sql_whichever_server_said_them() {
        let default = |cells: &[&str], quotes| match column(&row(cells), false, quotes).default {
            Some(ColumnDefault::Expression(said)) => said.to_string(),
            other => format!("{other:?}"),
        };
        let words = ["n", "varchar(9)", "YES", "it's", "", "", "", ""];
        assert_eq!(default(&words, false), "'it''s'");
        let quoted = ["n", "varchar(9)", "YES", "'it''s'", "", "-", "", ""];
        assert_eq!(default(&quoted, true), "'it''s'");
        let now = [
            "n",
            "timestamp",
            "NO",
            "CURRENT_TIMESTAMP",
            "DEFAULT_GENERATED on update CURRENT_TIMESTAMP",
            "",
            "",
            "",
        ];
        assert_eq!(
            default(&now, false),
            "CURRENT_TIMESTAMP ON UPDATE CURRENT_TIMESTAMP"
        );
        let none = ["n", "int", "YES", "NULL", "", "-", "", ""];
        assert_eq!(default(&none, true), "None");
        let number = ["n", "decimal(9,2)", "YES", "1.50", "", "", "", ""];
        assert_eq!(default(&number, false), "1.50");
    }

    #[test]
    fn rows_go_by_a_key_that_is_never_missing() {
        let columns: Vec<ColumnDetail> = [
            ["a", "int", "NO", "-", "", "", "select", ""],
            ["b", "varchar(9)", "YES", "-", "", "", "select", ""],
            ["f", "float", "NO", "-", "", "", "select", ""],
        ]
        .iter()
        .map(|cells| column(&row(cells), false, false))
        .collect();
        let index = |name: &str, column: &str, part: &str| {
            row(&[name, "1", column, "A", part, "0", "BTREE", "3", "-"])
        };
        let key = |rows: Vec<Row>| {
            row_key(&listed(rows), &columns).map(|key| key.columns[0].name.to_string())
        };
        assert_eq!(key(vec![index("b", "b", "-")]), None, "may be missing");
        assert_eq!(key(vec![index("PRIMARY", "f", "-")]), None, "only near");
        assert_eq!(key(vec![index("part", "a", "4")]), None, "the start of one");
        assert_eq!(
            key(vec![index("b", "b", "-"), index("z", "a", "-")]).as_deref(),
            Some("a")
        );
    }
}
