//! What is kept that reads each table: the questions, dashboards and
//! conversations a table's page names at its foot, and those opened lately,
//! under Explorer's list. One state for the window, read from Sequelizer's
//! own file; nothing is asked of the database.

use std::collections::BTreeSet;
use std::time::SystemTime;

use gpui::{App, Context, SharedString, Task, Window};
use sequelizer_context::{Catalog, Name};
use sequelizer_sql::tables_in;
use sequelizer_store::{Kept, KeptAs, Scope};

use super::{Link, Shell};
use crate::assets::Icon;
use crate::editor::Source;
use crate::local::Local;
use crate::units;

/// Named under Explorer's list.
const LATELY: usize = 4;

/// Something kept, and the tables it reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Use {
    pub what: KeptAs,
    pub name: SharedString,
    opened_at: Option<SystemTime>,
    tables: Vec<Name>,
    /// Those of their columns it names.
    columns: BTreeSet<Box<str>>,
}

/// The columns of `tables` that `sql` names, in any case.
fn columns_named(sql: &[Box<str>], tables: &[Name], catalog: &Catalog) -> BTreeSet<Box<str>> {
    let words: BTreeSet<String> = sql
        .iter()
        .flat_map(|sql| sql.split(|c: char| !c.is_alphanumeric() && c != '_'))
        .map(str::to_lowercase)
        .collect();
    let all = tables.iter().filter_map(|name| catalog.get(name));
    all.flat_map(|table| &table.columns)
        .filter(|column| words.contains(&column.name.to_lowercase()))
        // What is kept owns its names.
        .map(|column| column.name.clone())
        .collect()
}

impl Use {
    fn of(kept: Kept, source: &Source) -> Self {
        let path: Vec<&str> = source.search_path.iter().map(|s| &**s).collect();
        let mut tables: Vec<Name> = kept
            .sql
            .iter()
            .flat_map(|sql| tables_in(source.dialect, sql, &source.catalog, &path))
            .collect();
        tables.sort();
        tables.dedup();
        let columns = columns_named(&kept.sql, &tables, &source.catalog);
        Self {
            what: kept.what,
            name: kept.name.into(),
            columns,
            opened_at: kept.opened_at,
            tables,
        }
    }
}

/// The three kinds, in the order a table's foot names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sort {
    Questions,
    Dashboards,
    Conversations,
}

impl Sort {
    pub const ALL: [Self; 3] = [Self::Questions, Self::Dashboards, Self::Conversations];

    pub const fn of(what: KeptAs) -> Self {
        match what {
            KeptAs::Question(_) => Self::Questions,
            KeptAs::Dashboard(_) => Self::Dashboards,
            KeptAs::Thread(_) => Self::Conversations,
        }
    }

    pub const fn icon(self) -> Icon {
        match self {
            Self::Questions => Icon::Question,
            Self::Dashboards => Icon::Overview,
            Self::Conversations => Icon::Chat,
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            Self::Questions => "used-by-questions",
            Self::Dashboards => "used-by-dashboards",
            Self::Conversations => "used-by-conversations",
        }
    }

    /// "4 questions".
    pub fn counted(self, count: usize) -> String {
        let (one, many) = match self {
            Self::Questions => ("question", "questions"),
            Self::Dashboards => ("dashboard", "dashboards"),
            Self::Conversations => ("conversation", "conversations"),
        };
        units::count(u64::try_from(count).unwrap_or(u64::MAX), one, many)
    }
}

/// What is kept for the window's database.
#[derive(Default)]
pub(super) struct Uses {
    kept: Vec<Use>,
    /// Kept so a newer read replaces it.
    reading: Option<Task<()>>,
}

impl Uses {
    /// What reads `schema.table`, of one sort.
    pub fn by<'a>(
        &'a self,
        sort: Sort,
        schema: &'a str,
        table: &'a str,
    ) -> impl Iterator<Item = &'a Use> {
        self.kept.iter().filter(move |kept| {
            Sort::of(kept.what) == sort
                && kept
                    .tables
                    .iter()
                    .any(|name| *name.schema == *schema && *name.table == *table)
        })
    }

    /// What reads one of `lines`: a table's column, or the table whole
    /// where none is said. Questions first, then dashboards.
    pub fn reading(&self, lines: &BTreeSet<(&Name, Option<&str>)>) -> Vec<&Use> {
        let reads = |kept: &&Use| {
            lines.iter().any(|(table, column)| {
                kept.tables.contains(table)
                    && column.is_none_or(|column| kept.columns.contains(column))
            })
        };
        self.kept.iter().filter(reads).collect()
    }

    /// The questions and dashboards opened last, the newest first.
    pub fn lately(&self) -> Vec<&Use> {
        let mut opened: Vec<&Use> = self
            .kept
            .iter()
            .filter(|kept| kept.opened_at.is_some())
            .collect();
        opened.sort_by_key(|kept| std::cmp::Reverse(kept.opened_at));
        opened.truncate(LATELY);
        opened
    }

    /// Reads what is kept again, the tables found on the store's thread.
    fn read(&mut self, (team, here): (Key, Key), source: Source, talks: bool, cx: &Context<Self>) {
        let asked = cx.global::<Local>().ask(move |store| {
            let kept = store.kept(scope(&team), scope(&here))?;
            let uses = kept
                .into_iter()
                .filter(|kept| talks || !matches!(kept.what, KeptAs::Thread(_)))
                .map(|kept| Use::of(kept, &source));
            Ok::<_, sequelizer_store::Error>(uses.collect::<Vec<_>>())
        });
        self.reading = Some(cx.spawn(async move |uses, cx| {
            // Unread, the page and the list only say less.
            let Some(Ok(kept)) = asked.await else {
                return;
            };
            uses.update(cx, |uses, cx| {
                if uses.kept != kept {
                    uses.kept = kept;
                    cx.notify();
                }
            })
            // The window closed meanwhile.
            .ok();
        }));
    }
}

/// A connection, or a database of the team's, and the database's name.
type Key = (Box<str>, Box<str>);

fn scope((connection, database): &Key) -> Scope<'_> {
    Scope {
        connection,
        database,
    }
}

/// Notes that a person opened `what` just now.
pub(super) fn opened(what: KeptAs, cx: &App) {
    cx.global::<Local>().send(move |store| {
        // Only "Used lately" goes without it.
        store.note_opened(what).ok();
    });
}

impl Shell {
    /// Reads what is kept again: once the tables are known, on coming back
    /// from another section, and as something is kept.
    pub(super) fn read_uses(&self, cx: &mut Context<Self>) {
        let Link::Open { label, connection } = &self.link else {
            return;
        };
        let database = connection.database();
        let team = self.knowledge_key(label, database);
        let here = (Box::from(&**label), Box::from(database));
        // The job's own; the catalog in it is shared.
        let source = self.source.clone();
        let talks = self.ai_on(cx);
        self.uses
            .update(cx, |uses, cx| uses.read((team, here), source, talks, cx));
    }

    /// Opens something kept where it lives.
    pub(super) fn open_kept(&mut self, what: KeptAs, window: &mut Window, cx: &mut Context<Self>) {
        match what {
            KeptAs::Question(id) => self.show_question(id, window, cx),
            KeptAs::Dashboard(id) => self.show_dashboard(id, window, cx),
            KeptAs::Thread(id) => self.show_conversation(id, window, cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use sequelizer_context::{Column, Table};

    use super::*;

    fn kept(what: KeptAs, name: &str, opened: Option<u64>, sql: &[&str]) -> Kept {
        Kept {
            what,
            name: name.into(),
            opened_at: opened.map(|s| SystemTime::UNIX_EPOCH + Duration::from_secs(s)),
            sql: sql.iter().map(|sql| (*sql).into()).collect(),
        }
    }

    #[test]
    fn a_table_is_used_by_what_reads_it_and_the_last_opened_come_first() {
        let table = |name| Table::new(Name::new("sales", name), vec![Column::new("id", "bigint")]);
        let source = Source {
            catalog: Arc::new(Catalog::new(vec![table("orders"), table("refunds")])),
            ..Source::default()
        };
        let uses = Uses {
            kept: [
                kept(
                    KeptAs::Question(1),
                    "Refunds",
                    Some(5),
                    &["SELECT * FROM sales.refunds"],
                ),
                kept(
                    KeptAs::Question(2),
                    "Orders",
                    None,
                    &["SELECT * FROM sales.orders"],
                ),
                kept(
                    KeptAs::Question(3),
                    "Ids",
                    None,
                    &["SELECT o.ID FROM sales.orders o"],
                ),
                kept(
                    KeptAs::Dashboard(1),
                    "Returns",
                    Some(9),
                    &["SELECT * FROM sales.refunds", "SELECT 1 FROM sales.refunds"],
                ),
            ]
            .into_iter()
            .map(|kept| Use::of(kept, &source))
            .collect(),
            reading: None,
        };
        let by = |sort, table| -> Vec<&str> {
            uses.by(sort, "sales", table)
                .map(|kept| &*kept.name)
                .collect()
        };
        let refunds = Name::new("sales", "refunds");
        let orders = Name::new("sales", "orders");
        let reading = |lines: &[(&Name, Option<&str>)]| -> Vec<String> {
            let found = uses.reading(&lines.iter().copied().collect());
            found.iter().map(|kept| kept.name.to_string()).collect()
        };
        assert_eq!(reading(&[(&refunds, None)]), ["Refunds", "Returns"]);
        assert_eq!(reading(&[(&orders, Some("id"))]), ["Ids"]);
        assert!(reading(&[(&refunds, Some("id"))]).is_empty(), "not named");
        assert_eq!(by(Sort::Questions, "refunds"), ["Refunds"]);
        assert_eq!(by(Sort::Dashboards, "refunds"), ["Returns"], "once");
        assert_eq!(by(Sort::Dashboards, "orders").len(), 0);
        let lately: Vec<&str> = uses.lately().iter().map(|kept| &*kept.name).collect();
        assert_eq!(
            lately,
            ["Returns", "Refunds"],
            "one never opened isn't said"
        );
        assert_eq!(Sort::Questions.counted(1), "1 question");
    }
}
