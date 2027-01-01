//! What Meaning knows of the columns a result holds, told to its grid: the
//! server says which table's column each one is, whatever the query calls
//! it, so a column renamed there is still known and a computed one isn't
//! mistaken for another.

use std::collections::HashMap;

use gpui::{App, Context, Window};
use sequelizer_context::meaning::Standing;
use sequelizer_context::{Name, meaning::every_column};
use sequelizer_engine::result::Origin;

use super::{Shell, Shown};
use crate::grid::Told;

/// The columns asked about so far, by the server's own numbers; `None`
/// for one no longer there. Forgotten when the catalog is read again.
pub(super) type Origins = HashMap<Origin, Option<(Name, Box<str>)>>;

impl Shell {
    /// Tells every result shown what is known of its columns.
    pub(super) fn tell_all(&self, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            for index in 0..=tab.more.len() {
                self.tell_columns(tab.number, index, cx);
            }
        }
    }

    /// Tells tab `number`'s result at `index` what is known of its
    /// columns, first asking the server whose they are where that isn't
    /// known yet. Nothing is asked while nothing is known of any table.
    pub(super) fn tell_columns(&self, number: u32, index: usize, cx: &mut Context<Self>) {
        let knows = self.meaning.as_ref();
        if knows.is_none_or(|hold| !hold.view.read(cx).knows_a_table()) {
            return;
        }
        let Some(tab) = self.tabs.iter().find(|tab| tab.number == number) else {
            return;
        };
        let Some(grid) = tab.grid(index) else {
            return;
        };
        let Some(columns) = grid.read(cx).columns() else {
            return;
        };
        let table = match tab.object.as_ref().map(|object| &object.view) {
            Some(Shown::Table(view)) => Some(view.read(cx).qualified()),
            _ => None,
        };
        let unknown: Vec<Origin> = columns
            .iter()
            .filter(|_| table.is_none())
            .filter_map(|column| column.from)
            .filter(|from| !self.origins.contains_key(from))
            .collect();
        if !unknown.is_empty() {
            self.ask_origins(unknown, (number, index), cx);
            return;
        }
        let told = columns
            .iter()
            .map(|column| {
                if let Some(table) = &table {
                    return self.told(table, &column.name, cx);
                }
                let (table, name) = self.origins.get(&column.from?)?.as_ref()?;
                self.told(table, name, cx)
            })
            .collect();
        // An entity handle is a cheap reference.
        let grid = grid.clone();
        grid.update(cx, |grid, cx| grid.tell(told, cx));
    }

    fn ask_origins(&self, unknown: Vec<Origin>, at: (u32, usize), cx: &Context<Self>) {
        let Some(connection) = self.link.connection() else {
            return;
        };
        let asking = connection.origins(&unknown);
        let asked = connection.spare();
        cx.spawn(async move |shell, cx| {
            // Refused (a transaction that failed, a connection lost): the
            // rows stay as they are, and the next run asks again.
            let Ok(found) = asking.await else { return };
            shell
                .update(cx, |shell, cx| {
                    // Another database's numbers name other columns.
                    if !shell.link.connection().is_some_and(|c| asked.is_of(c)) {
                        return;
                    }
                    let gone = unknown.into_iter().map(|origin| (origin, None));
                    shell.origins.extend(gone);
                    let named = found.into_iter();
                    let named = named.map(|(origin, table, name)| (origin, Some((table, name))));
                    shell.origins.extend(named);
                    shell.tell_columns(at.0, at.1, cx);
                })
                // The window closed meanwhile.
                .ok();
        })
        .detach();
    }

    /// What is known of `column` of `table`, if anything was said of it.
    fn told(&self, table: &Name, column: &str, cx: &App) -> Option<Told> {
        let meaning = self.meaning.as_ref()?.view.read(cx);
        let (at, facts, ledger) = meaning.used_here(table)?;
        let line = every_column(at, &facts, ledger)
            .into_iter()
            .find(|line| *line.column == *column)
            .filter(|line| line.means.is_some() || !line.chips.is_empty())?;
        let codes: Vec<_> = facts
            .column(column)
            .map(|said| said.codes.iter())
            .into_iter()
            .flatten()
            // The grid's own copies: it draws them.
            .map(|code| (code.value.clone(), code.means.to_string().into()))
            .collect();
        // Its unit and whether it is personal; the codes are listed.
        let kinds = line.chips.iter().filter(|chip| {
            let code = chip.split_once(": ").map(|(value, _)| value);
            code.is_none_or(|value| codes.iter().all(|(known, _)| **known != *value))
        });
        let sure = match line.standing {
            Standing::Checked => "AI, checked against the data",
            standing => standing.words(),
        };
        let sure: Vec<&str> = kinds.map(|kind| &**kind).chain([sure]).collect();
        Some(Told {
            table: table.clone(),
            column: line.column,
            type_name: line.type_name.to_string().into(),
            means: line.means.map(|means| means.to_string().into()),
            sure: sure.join(" · ").into(),
            codes,
        })
    }

    /// Opens `column` of `table` to change what it means, on its Meaning
    /// tab.
    pub(super) fn edit_meaning(
        &mut self,
        table: &Name,
        column: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_meaning_of(table, window, cx);
        let tab = self.active_tab().and_then(|tab| tab.object.as_ref());
        if let Some(Shown::Table(view)) = tab.map(|object| &object.view) {
            view.update(cx, |view, cx| view.edit_meaning(column, cx));
        }
    }
}
