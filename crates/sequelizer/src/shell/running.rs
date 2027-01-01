//! What a tab runs: one statement after another, each recorded, and what
//! each leaves the session in.

use gpui::{Context, Entity, Focusable as _, Window};
use sequelizer_engine::plan::Explain;
use sequelizer_store::Scope;

use super::batch::{Batch, Queued};
use super::{LastRun, Panel, Running, Shell, new_grid, txn, watch_grid};
use crate::editor::{Source, SqlEditor};
use crate::grid::{Renamed, ResultGrid};
use crate::local::Local;

/// Marks in the editor where `sql`, `offset` into it, failed, and offers in
/// `grid` the table it likely meant where the server knows none by the name
/// in it.
fn show_error(
    source: &Source,
    (sql, offset): (&str, usize),
    (message, at): &(Box<str>, Option<usize>),
    (editor, grid): (&Entity<SqlEditor>, &Entity<ResultGrid>),
    cx: &mut Context<Shell>,
) {
    if let Some(at) = at {
        editor.update(cx, |editor, cx| editor.mark_error(offset + at, cx));
    }
    let Some(meant) = source.meant(sql, message) else {
        return;
    };
    let Some(wrong) = sql.get(meant.range.clone()) else {
        return;
    };
    let renamed = Renamed {
        range: offset + meant.range.start..offset + meant.range.end,
        wrong: wrong.into(),
        right: meant.name.into(),
    };
    grid.update(cx, |grid, cx| grid.offer_name(renamed, cx));
}

impl Shell {
    /// Asks for the plan of the statement at `range` in tab `number`'s
    /// editor and shows the Plan tab. Asking closes the connection's open
    /// result, as running another statement would.
    pub(super) fn explain(
        &mut self,
        number: u32,
        editor: &Entity<SqlEditor>,
        range: std::ops::Range<usize>,
        how: Explain,
        cx: &mut Context<Self>,
    ) {
        self.wake(cx);
        // Timing it runs it.
        if how == Explain::Run
            && let Some(index) = self.tab_index(number)
            && self.hold_carried(index, std::slice::from_ref(&range), cx)
        {
            return;
        }
        // A statement running now would lose its cursor to the plan.
        if self.link.connection().is_none() || self.tabs.iter().any(|t| t.running.is_some()) {
            return;
        }
        if let Some(owner) = self.cursor_owner.take()
            && let Some(other) = self.tab_index(owner).and_then(|i| self.tabs.get(i))
        {
            for grid in other.grids() {
                grid.update(cx, ResultGrid::release);
            }
        }
        // Copied: the editor's text is borrowed from `cx`, which asking needs.
        let sql: Box<str> = editor.read(cx).slice(range).into();
        let (Some(connection), Some(tab)) = (
            self.link.connection(),
            self.tabs.iter_mut().find(|tab| tab.number == number),
        ) else {
            return;
        };
        tab.plan
            .update(cx, |plan, cx| plan.explain(connection, &sql, how, cx));
        tab.panel = Panel::Plan;
        cx.notify();
    }

    /// Runs the statements at `ranges` in the tab's editor, one after
    /// another, each into a result of its own.
    pub(super) fn run(
        &mut self,
        number: u32,
        editor: &Entity<SqlEditor>,
        ranges: &[std::ops::Range<usize>],
        cx: &mut Context<Self>,
    ) {
        if self.link.connection().is_none()
            || ranges.is_empty()
            || self.waits_for_connection(number, editor, ranges, cx)
        {
            return;
        }
        let Some(index) = self.tab_index(number) else {
            return;
        };
        if self.hold_carried(index, ranges, cx) {
            return;
        }
        // The connection holds one cursor: running here replaces the one
        // another tab is reading from, so that tab stops reading.
        if let Some(owner) = self.cursor_owner.filter(|owner| *owner != number)
            && let Some(other) = self.tab_index(owner).and_then(|i| self.tabs.get(i))
        {
            for grid in other.grids() {
                grid.update(cx, ResultGrid::release);
            }
        }
        self.cursor_owner = Some(number);
        let editor = editor.read(cx);
        let statements = ranges
            .iter()
            .map(|range| Queued {
                // Copied: the editor's text is borrowed from `cx`, which
                // running needs, and history keeps the statement as it ran.
                sql: editor.slice(range.clone()).into(),
                offset: Some(range.start),
                start: editor.place(range.start),
            })
            .collect();
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        // Results from a longer run before have nothing to show now.
        tab.more.truncate(ranges.len() - 1);
        tab.batch = Batch::new(statements);
        self.start_next(number, None, cx);
    }

    /// Runs the tab's next statement, if one is waiting, into its own
    /// result; one that ran before it lets go of the cursor first.
    /// `window` is needed only to make a result for the second statement
    /// on.
    pub(super) fn start_next(
        &mut self,
        number: u32,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let ai = self.ai_on(cx);
        let scope = self.link.scope();
        // Its own: the window may be elsewhere once the statement ends.
        let ran_on = (scope.connection.into(), scope.database.into());
        let (Some(connection), Some(tab)) = (
            self.link.connection(),
            self.tabs.iter_mut().find(|tab| tab.number == number),
        ) else {
            return;
        };
        let at = tab.batch.current();
        if tab.grid(at).is_none() {
            let Some(window) = window else {
                return;
            };
            let grid = new_grid(cx);
            grid.update(cx, |grid, _| grid.offer_fix(ai));
            let watching = watch_grid(number, at, &grid, window, cx);
            tab.more.push((grid, watching));
        }
        let Some(next) = tab.batch.next() else {
            return;
        };
        if let Some(before) = at.checked_sub(1).and_then(|i| tab.grid(i)) {
            before.update(cx, ResultGrid::make_way);
        }
        if let Some(grid) = tab.grid(at) {
            grid.update(cx, |grid, cx| {
                grid.run(connection, &next.sql, next.start, cx);
            });
        }
        tab.running = Some(Running {
            sql: next.sql,
            offset: next.offset,
            on: ran_on,
            left: false,
        });
        // A run shows the statement running, whatever the panel showed; a
        // query changed and run again under its chart is drawn again.
        if tab.panel != Panel::Chart || tab.batch.is_several() {
            tab.panel = Panel::Result(at);
        }
        cx.notify();
    }

    /// Puts `name` where the editor has the wrong one, for the person to
    /// run again.
    pub(super) fn use_name(&self, meant: &Renamed, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        tab.editor.update(cx, |editor, cx| {
            // Changed since it failed, the name isn't there any more.
            if editor.text().get(meant.range.clone()) == Some(&*meant.wrong) {
                editor.replace_part(meant.range.clone(), &meant.right, cx);
            }
            editor.focus_handle(cx).focus(window, cx);
        });
    }

    /// Records the run in history, shows an error where it was found, and
    /// starts the next statement of the run unless this one failed.
    pub(super) fn finished(
        &mut self,
        number: u32,
        index: usize,
        last: LastRun,
        error: Option<&(Box<str>, Option<usize>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let owner = self.cursor_owner;
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.number == number) else {
            return;
        };
        let moved = tab.running.as_ref().is_some_and(|running| running.left);
        if moved && let Some(grid) = tab.grid(index) {
            grid.update(cx, ResultGrid::switched);
        }
        // Another tab ran after this one was queued: its statement has
        // already replaced this result's cursor.
        if owner != Some(number)
            && let Some(grid) = tab.grid(index)
        {
            grid.update(cx, ResultGrid::release);
        }
        // Only the statement running now reports. A table's Data, read
        // again, reports through the first result with nothing running.
        if tab.running.is_some() && index != tab.batch.current() {
            return;
        }
        tab.last = Some(last);
        let (took, rows) = (last.took, last.rows);
        let Some(ended) = tab.running.take() else {
            return;
        };
        let (sql, offset, on) = (ended.sql, ended.offset, ended.on);
        if !moved && !last.failed && sequelizer_sql::changes_structure(self.source.dialect, &sql) {
            self.look.owe();
        }
        let ran = (!moved && !last.failed && (tab.from.is_some() || tab.ends.is_some()))
            .then(|| Box::clone(&sql));
        tab.batch.ended(last);
        // A whole run of several went through: show it from the first.
        if !last.failed
            && tab.batch.is_several()
            && tab.batch.current() == tab.batch.len()
            && matches!(tab.panel, Panel::Result(_))
        {
            tab.panel = Panel::Result(0);
        }
        if let (Some(offset), Some(error), Some(grid)) = (offset, error, tab.grid(index)) {
            show_error(&self.source, (&sql, offset), error, (&tab.editor, grid), cx);
        }
        // Once a run of several is over, by its last.
        let is_over = tab.batch.current() == tab.batch.len();
        if !last.failed
            && !moved
            && is_over
            && let Some(at) = self.tab_index(number)
        {
            self.ran_early.retain(|(early, _)| *early != number);
            if self.assistant.read(cx).reads_tables() {
                // Its own copy: history keeps the other.
                self.ran_early.push((number, sql.clone()));
            } else {
                self.call_after(at, &sql);
                self.note_tabs(cx);
            }
        }
        cx.notify();
        let (connection_label, database) = on;
        // Copied into the job: the store's thread outlives this call.
        let error = error.map(|(message, _)| message.clone());
        let duration_ms = u32::try_from(took.as_millis()).unwrap_or(u32::MAX);
        cx.global::<Local>().send(move |store| {
            let ran = sequelizer_store::Ran {
                scope: Scope {
                    connection: &connection_label,
                    database: &database,
                },
                sql: &sql,
                actor: sequelizer_store::Actor::Person,
                duration_ms,
                rows,
                error: error.as_deref(),
            };
            // History is a convenience: a failed write must not stop work.
            let done = store.record(&ran);
            store.noted(done);
        });
        // The store's jobs run in order, so this reads the new entry.
        if self.history_shown() {
            self.load_history(cx);
        }
        if let Some(sql) = ran {
            self.ran_for_optimise(number, &sql, took, cx);
            self.ran_for_monitor(number, &sql, cx);
        }
        if moved {
            return;
        }
        // Asked before the next statement is sent: the connection answers
        // in order, so this is the session as this statement left it.
        if let Some(connection) = self.link.connection() {
            let asking = connection.transaction();
            let asked = connection.spare();
            cx.spawn(async move |shell, cx| {
                // A connection gone says so on its next statement.
                if let Ok(state) = asking.await {
                    shell
                        .update(cx, |shell, cx| {
                            // On another connection since, its state is that one's.
                            if shell.link.connection().is_some_and(|c| asked.is_of(c)) {
                                shell.transaction_is(state, cx);
                            }
                        })
                        .ok();
                }
            })
            .detach();
        }
        if owner == Some(number) {
            self.start_next(number, Some(window), cx);
        }
    }

    /// A statement left the session in `state`.
    pub(super) fn transaction_is(
        &mut self,
        state: sequelizer_engine::Transaction,
        cx: &mut Context<Self>,
    ) {
        if self.txn.ran(state, std::time::Instant::now()) {
            // Its age is written in minutes: redrawn once a minute while
            // it is open, and not at all once it ends (the task drops).
            self.txn.tick = Some(cx.spawn(async move |shell, cx| {
                loop {
                    cx.background_executor().timer(txn::TICK).await;
                    if shell.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }));
        }
        self.look_after_change(cx);
        cx.notify();
    }

    /// Runs `sql`, which the window wrote (BEGIN, COMMIT, ROLLBACK), in the
    /// active tab as if typed there, so it is recorded like any other.
    pub(super) fn run_own(&mut self, sql: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let number = tab.number;
        if self.link.connection().is_none() || tab.running.is_some() {
            return;
        }
        if let Some(owner) = self.cursor_owner.filter(|owner| *owner != number)
            && let Some(other) = self.tab_index(owner).and_then(|i| self.tabs.get(i))
        {
            for grid in other.grids() {
                grid.update(cx, ResultGrid::release);
            }
        }
        self.cursor_owner = Some(number);
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        tab.more.clear();
        tab.batch = Batch::new(vec![Queued {
            sql: sql.into(),
            offset: None,
            start: (1, 1),
        }]);
        self.start_next(number, None, cx);
    }
}
