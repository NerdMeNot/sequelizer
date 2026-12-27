//! The query tabs of a window: opened, named, shown and closed.

use gpui::{Context, Focusable as _, Window, prelude::*};
use sequelizer_engine::Surface;

use super::batch::Batch;
use super::plan::{PlanEvent, PlanView};
use super::{
    AI_HINT, Panel, QueryTab, SPLIT, Shell, confirm_run, new_grid, query_chart, watch_grid,
};
use crate::editor::{EditorEvent, SqlEditor};

impl Shell {
    /// Whether an open query is called "Query `nth`".
    pub(super) fn is_nth_taken(&self, nth: u32) -> bool {
        self.tabs
            .iter()
            .any(|tab| tab.title.is_none() && tab.reads.is_none() && tab.nth == nth)
    }

    /// The lowest number no open query is called by. Tables and named
    /// queries take none.
    pub(super) fn lowest_free(&self) -> u32 {
        (1..=u32::MAX)
            .find(|nth| !self.is_nth_taken(*nth))
            .unwrap_or(u32::MAX)
    }

    /// The tables are read: the queries that ran before that are called
    /// after theirs.
    pub(super) fn call_early_ones(&mut self, cx: &mut Context<Self>) {
        for (number, sql) in std::mem::take(&mut self.ran_early) {
            if let Some(at) = self.tab_index(number) {
                self.call_after(at, &sql);
            }
        }
        self.note_tabs(cx);
        cx.notify();
    }

    /// Calls a query without a name after the tables `sql`, which it just
    /// ran, reads. One that reads none stays as it is called. Two on the
    /// same tables are told apart: "flights", "flights 2".
    pub(super) fn call_after(&mut self, index: usize, sql: &str) {
        let path: Vec<&str> = self.source.search_path.iter().map(|s| &**s).collect();
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        if tab.title.is_some() || tab.object.is_some() {
            return;
        }
        let Some(called) =
            sequelizer_sql::called_after(self.source.dialect, sql, &self.source.catalog, &path)
        else {
            return;
        };
        let is_still = tab.reads.as_ref().is_some_and(|now| {
            now.strip_prefix(&*called).is_some_and(|rest| {
                rest.is_empty()
                    || rest
                        .strip_prefix(' ')
                        .is_some_and(|nth| nth.parse::<u32>().is_ok())
            })
        });
        if is_still {
            return;
        }
        let is_taken = |name: &str| {
            let mut others = self.tabs.iter().enumerate().filter(|(at, _)| *at != index);
            others.any(|(_, tab)| tab.object.is_none() && *tab.name() == *name)
        };
        let name = if is_taken(&called) {
            (2..=u32::MAX)
                .map(|nth| format!("{called} {nth}"))
                .find(|name| !is_taken(name))
                .unwrap_or(called)
        } else {
            called
        };
        if let Some(tab) = self.tabs.get_mut(index) {
            tab.reads = Some(name.into());
        }
    }

    /// Opens a query tab holding `text` after the others, and shows it.
    pub fn new_tab(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let number = self.next_tab;
        self.next_tab += 1;
        let nth = self.lowest_free();
        // Each editor holds the source; the catalog in it is shared.
        let source = self.source.clone();
        let ai = self.ai_on(cx);
        let window_of = cx.weak_entity();
        let editor = cx.new(|cx| {
            let mut editor = SqlEditor::new(text, cx);
            editor.set_means(Box::new(move |table, cx| {
                window_of.upgrade()?.read(cx).means(table, cx)
            }));
            editor.set_hint(ai.then_some(AI_HINT), cx);
            editor.set_source(source, cx);
            editor
        });
        let results = new_grid(cx);
        results.update(cx, |results, _| results.offer_fix(ai));
        let run = cx.subscribe_in(
            &editor,
            window,
            move |shell, editor, event: &EditorEvent, window, cx| match event {
                // Plain words are written as SQL in their place.
                EditorEvent::Run(_) if shell.writes_here(editor, cx) => {
                    // The bar open already is writing them.
                    if shell.editing.is_none() {
                        shell.edit_with_ai(window, cx);
                    }
                }
                EditorEvent::Run(range) => {
                    shell.run(number, editor, std::slice::from_ref(range), cx);
                }
                EditorEvent::RunAll(ranges) => shell.run(number, editor, ranges, cx),
                EditorEvent::Explain(range, how) => {
                    shell.explain(number, editor, range.clone(), *how, cx);
                }
                EditorEvent::Edited => {
                    if let Some(tab) = shell.tabs.iter_mut().find(|tab| tab.number == number) {
                        tab.hold_against_question(editor.read(cx));
                        tab.hold_against_kept(editor.read(cx).text());
                    }
                    shell.keep_if_preview(number, cx);
                    shell.note_tabs(cx);
                }
            },
        );
        let finished = watch_grid(number, 0, &results, window, cx);
        let plan = cx.new(|_| PlanView::new());
        let confirm = cx.subscribe_in(&plan, window, |_, plan, event, window, cx| match event {
            PlanEvent::ConfirmRun => confirm_run(plan, window, cx),
        });
        // An entity handle is a cheap reference.
        let drawn = results.clone();
        let chart = cx.new(|cx| query_chart::QueryChart::new(drawn, cx));
        // The status bar shows the cursor's line and column.
        let moved = cx.observe(&editor, |_, _, cx| cx.notify());
        self.tabs.push(QueryTab {
            number,
            nth,
            title: None,
            reads: None,
            preview: false,
            editor,
            results,
            more: Vec::new(),
            batch: Batch::default(),
            running: None,
            last: None,
            split: SPLIT,
            panel: Panel::Result(0),
            object: None,
            chart,
            plan,
            kept: None,
            question: None,
            arrived: None,
            came: None,
            made_for: None,
            from: None,
            ends: None,
            comments: None,
            check: None,
            waiting: None,
            seen: 0,
            _events: [run, finished, moved, confirm],
        });
        self.show_tab(self.tabs.len() - 1, window, cx);
    }

    /// Shows the tab at `index` and puts the cursor in its editor. The
    /// connection screen, if open, gives way.
    pub(super) fn show_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        match &tab.object {
            Some(object) => object.focus(window, cx),
            None => tab.editor.read(cx).focus_handle(cx).focus(window, cx),
        }
        // A tab is Work's: showing one leaves a full page.
        if self.surface != Surface::Work {
            self.read_uses(cx);
        }
        self.surface = Surface::Work;
        self.active = index;
        self.shows += 1;
        if let Some(tab) = self.tabs.get_mut(index) {
            tab.seen = self.shows;
        }
        self.note_tabs(cx);
        self.reader_follows(cx);
        cx.notify();
    }

    /// Closes the tab at `index`; closing the last one closes the window.
    /// A result still reading from the server gives its cursor back first.
    pub(super) fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        if self.tabs.len() == 1 {
            // Closed on purpose: not brought back.
            self.close_emptied(window, cx);
            return;
        }
        let tab = self.tabs.remove(index);
        self.note_closed(&tab, cx);
        // Its inline edit goes with it: the bar lives in its editor.
        if self
            .editing
            .as_ref()
            .is_some_and(|(number, _, _)| *number == tab.number)
        {
            self.editing = None;
        }
        if self.cursor_owner == Some(tab.number) {
            self.cursor_owner = None;
            for grid in tab.grids() {
                grid.update(cx, |results, cx| results.close(cx));
            }
        }
        if index != self.active {
            let active = self.active - usize::from(index < self.active);
            self.show_tab(active, window, cx);
            return;
        }
        // Its neighbour in the same section, else the tab seen last.
        let section = tab.section();
        let next = self.tabs_of(section).find(|(at, _)| *at >= index);
        let beside = next.or_else(|| self.tabs_of(section).last());
        let seen = || self.tabs.iter().enumerate().max_by_key(|(_, tab)| tab.seen);
        if let Some(at) = beside.or_else(seen).map(|(at, _)| at) {
            self.show_tab(at, window, cx);
        }
    }

    pub(super) fn tab_index(&self, number: u32) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.number == number)
    }

    pub(super) fn active_tab(&self) -> Option<&QueryTab> {
        self.tabs.get(self.active)
    }

    /// Shows the tab numbered `number`, if it is still open.
    pub fn show_tab_number(&mut self, number: u32, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.tab_index(number) {
            self.show_tab(index, window, cx);
        }
    }

    /// A preview tab the person edits is theirs: the next object opened
    /// takes a tab of its own instead of replacing their work.
    pub(super) fn keep_if_preview(&mut self, number: u32, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.number == number)
            && tab.preview
        {
            tab.preview = false;
            cx.notify();
        }
    }
}
