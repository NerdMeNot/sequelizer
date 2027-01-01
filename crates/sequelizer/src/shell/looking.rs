//! Looking something up without leaving where one is: the peek, and the
//! finder.

use gpui::{App, Context, Entity, Focusable as _, SharedString, Subscription, Window, prelude::*};
use sequelizer_engine::ObjectKind;

use super::conversations::ConversationList;
use super::explorer::Explorer;
use super::finder::{self, Finder, FinderEvent, Mode};
use super::peek::{self, Body, PeekEvent, PeekView, Plan};
use super::saved::SavedList;
use super::whole::{CellAt, How};
use super::{ObjectTab, Pending, Shell};
use crate::db::reads_into;
use crate::local::Local;
use crate::windows::{self, Then};

impl Shell {
    /// The peek, shared by every tab, and the shell's subscription to it.
    pub(super) fn peek_view(
        window: &Window,
        cx: &mut Context<Self>,
    ) -> (Entity<PeekView>, Subscription) {
        let peek = cx.new(|cx| PeekView::new(cx));
        let events = cx.subscribe_in(&peek, window, |shell, _, event: &PeekEvent, window, cx| {
            shell.peeked(event, window, cx);
        });
        (peek, events)
    }

    /// ⌘P and ⌘K, and what picking in them does.
    pub(super) fn finder_view(
        (explorer, saved_sql, conversations): (
            &Entity<Explorer>,
            &Entity<SavedList>,
            &Entity<ConversationList>,
        ),
        window: &Window,
        cx: &mut Context<Self>,
    ) -> (Entity<Finder>, Subscription) {
        let finder = cx.new(|cx| {
            let mut finder = Finder::new(explorer.clone(), window, cx);
            // Entity handles are cheap references.
            finder.search_saved(saved_sql.clone());
            finder.search_talks(conversations.clone());
            finder
        });
        let finder_events = cx.subscribe_in(
            &finder,
            window,
            |shell, finder, event: &FinderEvent, window, cx| {
                shell.found(finder, event, window, cx);
            },
        );
        (finder, finder_events)
    }

    /// Something was typed or picked in ⌘P or ⌘K.
    pub(super) fn found(
        &mut self,
        finder: &Entity<Finder>,
        event: &FinderEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(event, FinderEvent::Typed) {
            self.finding = false;
        }
        match event {
            FinderEvent::Open {
                schema,
                name,
                kind,
                beside,
            } => {
                self.open_object(schema, name, *kind, *beside, *beside, window, cx);
            }
            FinderEvent::Typed => {
                finder.update(cx, |finder, cx| {
                    if let Some(connection) = self.link.connection() {
                        finder.search_mentions(connection, cx);
                    }
                    finder.search_elsewhere(cx);
                    finder.recall(self.link.scope(), cx);
                });
            }
            FinderEvent::GoTo(id) => {
                let here = self.saved.as_ref().is_some_and(|s| s.id == *id);
                if here {
                    let active = self.active;
                    self.show_tab(active, window, cx);
                } else {
                    let id = *id;
                    cx.defer(move |cx| {
                        windows::open_saved(id, Then::AsLeft, windows::Place::Here, cx);
                    });
                }
            }
            FinderEvent::GoToTab { window: at, number } => {
                if *at == window.window_handle().window_id().as_u64() {
                    self.show_tab_number(*number, window, cx);
                } else {
                    let (at, number) = (*at, *number);
                    cx.defer(move |cx| windows::show_tab(at, number, cx));
                }
                cx.notify();
            }
            FinderEvent::GoToTable { id, schema, name } => {
                // The other window keeps its own copy of the name.
                let table = Pending::Table((schema.clone(), name.clone()));
                let id = *id;
                cx.defer(move |cx| {
                    windows::open_saved(id, Then::See(table), windows::Place::Here, cx);
                });
            }
            FinderEvent::Command(index) => {
                let Some(action) = finder.read(cx).command(*index) else {
                    return;
                };
                let action = action.boxed_clone(); // dispatched once the finder is let go
                // It acts on the page it was asked from; one that is a
                // tab's alone goes to the tab.
                self.finder_gone(window, cx);
                let tabs = crate::shortcuts::is_a_tabs(&*action);
                if tabs || !window.is_action_available(&*action, cx) {
                    self.show_tab(self.active, window, cx);
                }
                window.dispatch_action(action, cx);
            }
            FinderEvent::OpenSaved(id) => {
                let list = self.saved_sql.clone();
                self.open_saved(*id, &list, window, cx);
            }
            FinderEvent::OpenQuestion(id) => {
                self.show_question(*id, window, cx);
            }
            FinderEvent::OpenDashboard(id) => {
                self.show_dashboard(*id, window, cx);
            }
            FinderEvent::Recall(sql) => {
                self.new_tab(sql, window, cx);
            }
            FinderEvent::Ask(question) => {
                self.ask_about(None, window, cx);
                if !question.is_empty() {
                    self.ask_assistant(question, window, cx);
                }
            }
            FinderEvent::OpenTalk(id) => {
                self.show_conversation(*id, window, cx);
            }
            FinderEvent::NewQuery => {
                self.new_tab("", window, cx);
            }
            FinderEvent::Closed => self.finder_gone(window, cx),
        }
    }

    /// The finder is put away: the page it was opened over stays, and has
    /// the keyboard again.
    pub(super) fn finder_gone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finding = false;
        match self.found_from.take() {
            Some(focus) => focus.focus(window, cx),
            None => self.focus_here(window, cx),
        }
        cx.notify();
    }

    /// Opens the peek on a cell of tab `number`'s results: as held, read
    /// whole by its row's key, or the row its foreign key points to.
    #[expect(
        clippy::too_many_arguments,
        reason = "a peek's tab, result, cell, and where to show it"
    )]
    pub(super) fn peek_at(
        &mut self,
        number: u32,
        index: usize,
        row: u64,
        column: usize,
        anchor: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.iter().find(|tab| tab.number == number) else {
            return;
        };
        let view = tab.object.as_ref().and_then(ObjectTab::table);
        let Some(grid) = tab.grid(index) else {
            return;
        };
        let grid = grid.read(cx);
        let references = view
            .and_then(|view| view.read(cx).references())
            .unwrap_or(&[]);
        let Some(plan) = peek::plan(grid, references, row, column) else {
            return;
        };
        let Some(this) = grid.columns().and_then(|columns| columns.get(column)) else {
            return;
        };
        // Copies of the column's name and type: the grid is let go of
        // before the peek is updated, and the peek keeps them anyway.
        let (name, type_name) = (this.name.clone(), this.type_name.clone());
        let is_member = view.is_some_and(|view| view.read(cx).member(&name).is_some());
        let cell = peek::Cell {
            dialect: self.source.dialect,
            column: &name,
            type_name: &type_name,
            row: row + 1,
            anchor,
            filterable: view.is_some() && !(is_member && matches!(plan, Plan::Show(Body::Null))),
            addable: tab.takes_members() && reads_into(self.source.dialect, &type_name),
        };
        let at = CellAt {
            number,
            index,
            row,
            column,
        };
        let whole = matches!(plan, Plan::Cut(_))
            .then(|| self.whole_cell(at, How::ByKey, cx))
            .flatten();
        let connection = self.link.connection();
        self.peek.update(cx, |peek, cx| match (plan, connection) {
            (Plan::Show(body), _) => peek.show(&cell, body, None, window, cx),
            (Plan::Cut(body), _) => {
                peek.show(&cell, body, None, window, cx);
                if let Some(whole) = whole {
                    peek.read_on(whole, cx);
                }
            }
            (Plan::Follow(pointed), Some(connection)) => {
                let reading = connection.referenced_row(
                    &pointed.schema,
                    &pointed.name,
                    pointed.columns.clone().into(),
                    pointed.values.clone().into(),
                );
                let task = cx.spawn(async move |peek, cx| {
                    let body = match reading.await {
                        Ok(row) => Body::Row { pointed, row },
                        Err(error) => Body::Gone(error.to_string().into()),
                    };
                    peek.update(cx, |peek, cx| peek.set_body(body, cx)).ok();
                });
                peek.show(&cell, Body::Reading, Some(task), window, cx);
            }
            (Plan::Follow(_), None) => {
                peek.show(&cell, Body::Gone("Not connected.".into()), None, window, cx);
            }
        });
        self.peeking = Some(at);
    }

    pub(super) fn peeked(
        &mut self,
        event: &PeekEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let from = self.peeking;
        match event {
            PeekEvent::Closed => {
                self.peeking = None;
                if let Some(tab) = self.tabs.get(self.active) {
                    tab.shown().read(cx).focus_handle(cx).focus(window, cx);
                }
            }
            PeekEvent::ReadOn => {
                if let Some(whole) = from.and_then(|at| self.whole_cell(at, How::Again, cx)) {
                    self.peek.update(cx, |peek, cx| peek.read_on(whole, cx));
                }
            }
            PeekEvent::Column(path) => {
                if let Some(at) = from {
                    // What it can't do, the reader says; here it is rare.
                    self.turn_column(at, path, window, cx).ok();
                }
            }
            PeekEvent::Beside => {
                self.peek.update(cx, PeekView::close);
                if let Some(at) = from {
                    let grid = self
                        .active_tab()
                        .and_then(|tab| tab.grid(at.index))
                        .cloned();
                    if let Some(grid) = grid {
                        grid.update(cx, |grid, cx| grid.pick(at.row, at.column, cx));
                    }
                }
                self.open_reader(window, cx);
            }
            PeekEvent::Filter(filters) => {
                let view = self
                    .tabs
                    .iter()
                    .find(|tab| from.is_some_and(|from| from.number == tab.number))
                    .and_then(|tab| tab.object.as_ref())
                    .and_then(ObjectTab::table);
                if let Some(view) = view {
                    // The bar's own copies.
                    let filters = filters.clone();
                    view.update(cx, |view, cx| view.add_filters(filters, cx));
                }
            }
            PeekEvent::Open {
                schema,
                name,
                filters,
            } => {
                self.open_object(schema, name, ObjectKind::Table, true, true, window, cx);
                // Shown now, wherever it was among the tabs.
                let opened = self
                    .active_tab()
                    .and_then(|tab| tab.object.as_ref())
                    .and_then(ObjectTab::table);
                if let Some(view) = opened {
                    // The new tab's own copies.
                    let filters = filters.clone();
                    view.update(cx, |view, cx| view.preset_filters(filters, cx));
                }
            }
        }
    }

    /// Shows ⌘P with `text` typed: only once there is a listing to search.
    pub(crate) fn go_to_object(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.find(text, Mode::Go, window, cx);
    }

    /// Shows ⌘P or ⌘K with `text` typed. ⌘K starts with the statements run
    /// lately. Offline, what is saved is found.
    pub(super) fn find(
        &mut self,
        text: &str,
        mode: Mode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.finding {
            self.found_from = window.focused(cx);
        }
        self.finding = true;
        let ai = self.ai_on(cx);
        let scope = self.link.scope();
        let can = self.can();
        self.finder.update(cx, |finder, cx| {
            finder.open(text, mode, (ai, can), window, cx);
            finder.recall(scope, cx);
        });
        if mode == Mode::Go {
            self.read_places(cx);
            if ai {
                self.load_conversations(cx);
            }
            let here = window.window_handle().window_id().as_u64();
            let tabs = self
                .open_tabs(here, true, cx)
                .into_iter()
                .chain(
                    windows::workspaces(cx)
                        .into_iter()
                        .filter(|(at, _)| *at != here)
                        .flat_map(|(at, shell)| shell.read(cx).open_tabs(at, false, cx)),
                )
                .collect();
            self.finder
                .update(cx, |finder, cx| finder.set_tabs(tabs, cx));
        }
        cx.notify();
    }

    /// This window's query tabs that hold SQL, for ⌘O (the active one
    /// left out when `here`).
    pub(super) fn open_tabs(&self, window: u64, here: bool, cx: &App) -> Vec<finder::OpenTab> {
        let place: SharedString = match self.environment() {
            Some(environment) => environment.name.to_string().into(),
            None => self.label(),
        };
        self.tabs
            .iter()
            .enumerate()
            .filter(|(at, tab)| tab.object.is_none() && !(here && *at == self.active))
            .filter_map(|(_, tab)| {
                let sql = tab.editor.read(cx).text();
                let line = sql
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty() && !l.starts_with("--"))?;
                let cut = sql
                    .char_indices()
                    .nth(4_096)
                    .map_or(sql, |(at, _)| sql.get(..at).unwrap_or(sql));
                Some(finder::OpenTab {
                    window,
                    here,
                    number: tab.number,
                    title: tab.name(),
                    // The finder's own copy of the line, cut to what shows.
                    line: line.chars().take(120).collect::<String>().into(),
                    text: cut.to_lowercase().into(),
                    // Shared: a cheap reference to the same text.
                    place: place.clone(),
                })
            })
            .collect()
    }

    /// Every saved connection, for ⌘P to go to: which has a window, and
    /// which is this one's.
    pub(super) fn read_places(&self, cx: &Context<Self>) {
        let here = self.saved.as_ref().map(|s| s.id);
        let windows = windows::open_ids(cx);
        let reading = cx.global::<Local>().ask(|store| store.connections());
        let finder = self.finder.downgrade();
        cx.spawn(async move |_, cx| {
            // Without the list, ⌘P still finds this database's objects.
            let Some(Ok(saved)) = reading.await else {
                return;
            };
            let places = saved
                .into_iter()
                .map(|saved| finder::Place {
                    window: windows.contains(&saved.id),
                    here: Some(saved.id) == here,
                    saved,
                })
                .collect();
            finder
                .update(cx, |finder, cx| finder.set_places(places, cx))
                .ok();
        })
        .detach();
    }
}
