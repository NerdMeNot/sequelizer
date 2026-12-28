//! What leaving would lose. A tab, a window, the whole app, or the database
//! a window is on: whatever goes, the same things are looked for and asked
//! about first. SQL isn't among them: a saved connection's window opens with
//! it as it was left.

use std::future::Future;

use gpui::{App, Context, PromptLevel, Window};
use sequelizer_engine::Dialect;
use sequelizer_store::KeptTab;

use super::{QueryTab, Shell};
use crate::frame::{Closing, PageEvent};
use crate::grid::ResultGrid;
use crate::units;

/// How many closed tabs ⇧⌘T can bring back.
const CLOSED: usize = 20;

/// Tabs on their way out.
#[derive(Default)]
pub(super) struct Leaving {
    /// The last tab was closed: the next window starts on the page. Taken
    /// back where the person stays after all.
    emptied: bool,
    /// Tabs closed in this window, the newest last.
    closed: Vec<KeptTab>,
}

impl Closing {
    const fn what(self) -> &'static str {
        match self {
            Self::Window => "Closing the window",
            Self::Connection => "Closing the connection",
            Self::App => "Quitting",
            Self::Database => "Connecting again",
            Self::Switch => "Going to another connection",
        }
    }

    /// What the button that goes on says, where nothing says it better.
    const fn button(self) -> &'static str {
        match self {
            Self::Window | Self::Connection => "Close Anyway",
            Self::App => "Quit Anyway",
            Self::Database => "Go On Anyway",
            Self::Switch => "Go Anyway",
        }
    }
}

impl QueryTab {
    /// What closing this tab would lose, in a line; SQL kept somewhere and
    /// changed since is asked about by itself (`kept.rs`).
    fn loses(&self, cx: &App) -> Option<String> {
        let view = self.object.as_ref().and_then(super::ObjectTab::table);
        let table = || {
            view.map_or_else(
                || self.name().to_string(),
                |view| view.read(cx).names().1.to_owned(),
            )
        };
        if view.is_some_and(|view| view.read(cx).is_committing()) {
            return Some(format!(
                "The changes to {} are being committed: you won\u{2019}t see how that ends.",
                table()
            ));
        }
        let changes = self.results.read(cx).unkept(cx);
        let changes = u64::try_from(changes).unwrap_or(u64::MAX);
        let uncommitted = (changes > 0).then(|| {
            let are = if changes == 1 {
                "isn\u{2019}t"
            } else {
                "aren\u{2019}t"
            };
            format!(
                "{} to {} {are} committed yet.",
                units::count(changes, "change", "changes"),
                table()
            )
        });
        uncommitted.or_else(|| {
            let waiting = u64::try_from(self.batch.waiting()).unwrap_or(u64::MAX);
            (waiting > 0).then(|| {
                let count = units::count(waiting, "statement", "statements");
                format!("{count} of {} won\u{2019}t run.", self.name())
            })
        })
    }

    /// The query running here, which stops with its connection.
    fn stops(&self) -> Option<String> {
        (self.object.is_none() && self.running.is_some())
            .then(|| format!("The query running in {} stops.", self.name()))
    }

    /// The statement running here changes something, and goes on without
    /// anybody to see how it ends.
    fn leaves_behind(&self, dialect: Dialect) -> Option<String> {
        let running = self.running.as_ref()?;
        (sequelizer_sql::changes_rows(dialect, &running.sql)
            || sequelizer_sql::changes_structure(dialect, &running.sql))
        .then(|| {
            format!(
                "The statement running in {} may still finish: you won\u{2019}t see how it ends.",
                self.name()
            )
        })
    }
}

impl Shell {
    /// Everything `closing` would lose, a line each.
    fn losing(&self, closing: Closing, cx: &App) -> Vec<String> {
        let rows = self.tabs.iter().filter_map(|tab| tab.loses(cx));
        // The tabs stay where only the database changes, and tell it.
        let goes = closing != Closing::Database;
        let dialect = self.source.dialect;
        let left = self.tabs.iter().filter(|_| goes);
        let left = left.filter_map(|tab| {
            let stops = || tab.stops().filter(|_| closing == Closing::Switch);
            tab.leaves_behind(dialect).or_else(stops)
        });
        // Going elsewhere is a press, not an end: what still works is said.
        let writes = closing == Closing::Switch && self.assistant.read(cx).busy();
        let answer = writes.then(|| "The answer being written in Converse stops.".to_owned());
        let board = self.dashboards.view.read(cx).unfinished();
        let question = self.questions.view.read(cx).unfinished();
        rows.chain(left)
            .chain(answer)
            .chain(board)
            .chain(question)
            .collect()
    }

    fn in_transaction(&self) -> bool {
        self.link.connection().is_some() && self.txn.state().is_open()
    }

    /// Whether anything would be lost by leaving.
    pub fn would_lose(&self, cx: &App) -> bool {
        self.in_transaction() || !self.losing(Closing::App, cx).is_empty()
    }

    /// Asks before `closing` loses anything. `None` where nothing would be
    /// lost; else whether the person goes on.
    pub fn ask_before(
        &self,
        closing: Closing,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl Future<Output = bool> + use<>> {
        let transaction = self.in_transaction();
        let lines = self.losing(closing, cx);
        if lines.is_empty() && !transaction {
            return None;
        }
        let what = closing.what();
        let rolls = format!(
            "{what} rolls it back: what it changed is undone, and the locks it holds are let go."
        );
        let (title, detail, button) = if lines.is_empty() {
            let button = match closing {
                Closing::Window | Closing::Connection => "Roll Back and Close",
                Closing::App => "Roll Back and Quit",
                Closing::Database => "Roll Back and Go On",
                Closing::Switch => "Roll Back and Go",
            };
            let title = format!("A transaction is open on {}", self.label());
            (title, rolls, button)
        } else {
            let open = transaction.then(|| format!("A transaction is open. {rolls}"));
            let all: Vec<String> = lines.into_iter().chain(open).collect();
            let title = format!("{what} loses work on {}", self.label());
            (title, all.join("\n"), closing.button())
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &title,
            Some(&detail),
            &[button, "Cancel"],
            cx,
        );
        // A prompt that went with its window agreed to nothing.
        Some(async move { answer.await == Ok(0) })
    }

    /// Whether this workspace may close now, with the window or on its
    /// own. Where that would lose something it asks first, and closes once
    /// the person agrees.
    pub fn may_close(
        &mut self,
        closing: Closing,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(agrees) = self.ask_before(closing, window, cx) else {
            self.keep_last(cx);
            return true;
        };
        cx.spawn_in(window, async move |shell, cx| {
            let goes = agrees.await;
            shell
                .update_in(cx, |shell, window, cx| {
                    if !goes {
                        shell.leaving.emptied = false;
                        return;
                    }
                    shell.keep_last(cx);
                    if closing == Closing::Connection {
                        cx.emit(PageEvent::Leave);
                    } else {
                        window.remove_window();
                    }
                })
                // The window closed meanwhile.
                .ok();
        })
        .detach();
        false
    }

    /// Closes this connection's workspace, asking first where that would
    /// lose something.
    pub(super) fn close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.may_close(Closing::Connection, window, cx) {
            cx.emit(PageEvent::Leave);
        }
    }

    /// Its last tab was closed, and the window goes with it.
    pub(super) fn close_emptied(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leaving.emptied = true;
        self.close_window(window, cx);
    }

    /// Whether the window goes because its last tab was closed; asked once.
    pub(super) const fn was_emptied(&mut self) -> bool {
        std::mem::replace(&mut self.leaving.emptied, false)
    }

    /// Asks before the tab at `index` takes what isn't committed with it;
    /// false where there is nothing of the kind.
    pub(super) fn ask_about_rows(
        &self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((number, line)) = self.tabs.get(index).and_then(|tab| {
            let behind = || tab.leaves_behind(self.source.dialect);
            Some((tab.number, tab.loses(cx).or_else(behind)?))
        }) else {
            return false;
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            "Close the tab?",
            Some(&line),
            &["Close Anyway", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |shell, cx| {
            if answer.await != Ok(0) {
                return;
            }
            shell
                .update_in(cx, |shell, window, cx| {
                    let Some(at) = shell.tab_index(number) else {
                        return;
                    };
                    if let Some(tab) = shell.tabs.get(at) {
                        tab.results.update(cx, ResultGrid::discard_edits);
                    }
                    shell.close_tab(at, window, cx);
                })
                // The window closed meanwhile.
                .ok();
        })
        .detach();
        true
    }

    /// Connects to `database` on the same server once nothing is lost by
    /// it, or the person agrees.
    pub(super) fn change_database(
        &self,
        database: &str,
        login: super::Login,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(agrees) = self.ask_before(Closing::Database, window, cx) else {
            self.switch_database(database, login, cx);
            return;
        };
        // The answer comes after this borrow.
        let database: Box<str> = database.into();
        cx.spawn(async move |shell, cx| {
            if !agrees.await {
                return;
            }
            shell
                .update(cx, |shell, cx| {
                    // Never committed to a table of the same name elsewhere.
                    for tab in &shell.tabs {
                        tab.results.update(cx, ResultGrid::discard_edits);
                    }
                    shell.switch_database(&database, login, cx);
                })
                // The window closed meanwhile.
                .ok();
        })
        .detach();
    }

    /// Remembers `tab`, on its way out, for ⇧⌘T. A blank one isn't.
    pub(super) fn note_closed(&mut self, tab: &QueryTab, cx: &App) {
        let kept = tab.kept(true, cx).filter(|kept| match kept {
            KeptTab::Query(query) => !query.sql.trim().is_empty(),
            KeptTab::Page => false,
            KeptTab::Object { .. } => true,
        });
        let Some(kept) = kept else {
            return;
        };
        if self.leaving.closed.len() == CLOSED {
            self.leaving.closed.remove(0);
        }
        self.leaving.closed.push(kept);
    }

    /// ⇧⌘T: the tab closed last, as it was, unrun.
    pub(super) fn reopen_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.leaving.closed.pop() {
            Some(KeptTab::Query(query)) => {
                self.bring_back(query, window, cx);
            }
            Some(KeptTab::Object { schema, name, kind }) => {
                self.open_object(&schema, &name, kind, true, true, window, cx);
            }
            Some(KeptTab::Page) | None => {}
        }
    }
}
