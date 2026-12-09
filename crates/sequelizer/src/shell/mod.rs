//! The window, as the design's anatomy board lays it out: the title bar,
//! the section rail and its list, query tabs over the work surface, and the
//! status bar. The assistant dock and the bottom panel's other views come
//! with their screens.

mod chrome;
mod history;
mod sample;

use std::time::Duration;

use gpui::{
    Action, App, Context, Entity, FocusHandle, Focusable, IntoElement, KeyBinding, MouseButton,
    MouseMoveEvent, ParentElement, Render, Styled, Subscription, Task, Window, actions, div,
    prelude::*,
};
use sequelizer_engine::Environment;
use sequelizer_pg::Tls;
use sequelizer_store::SavedConnection;

use crate::Cancel;
use crate::connections::{ConnectionForm, FormEvent};
use crate::db::{self, Connection, Password, Target};
use crate::editor::{EditorEvent, Source, SqlEditor};
use crate::grid::{ResultEvent, ResultGrid};
use crate::io::Io;
use crate::local::Local;
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, size};
use history::{History, HistoryEvent};

actions!(
    shell,
    [
        NewTab,
        CloseTab,
        NextTab,
        PreviousTab,
        ToggleList,
        ToggleAppearance
    ]
);

/// Cmd-1 to Cmd-9: show the tab at this index (Cmd-9 the last).
#[derive(Debug, Clone, PartialEq, Eq, Action)]
#[action(namespace = shell, no_json)]
pub struct SelectTab(pub usize);

/// The window's shortcuts. They work wherever focus is in the window.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-t", NewTab, None),
        KeyBinding::new("cmd-w", CloseTab, None),
        KeyBinding::new("ctrl-tab", NextTab, None),
        KeyBinding::new("cmd-shift-]", NextTab, None),
        KeyBinding::new("ctrl-shift-tab", PreviousTab, None),
        KeyBinding::new("cmd-shift-[", PreviousTab, None),
        KeyBinding::new("cmd-b", ToggleList, None),
    ]);
    let digits = ["1", "2", "3", "4", "5", "6", "7", "8", "9"];
    cx.bind_keys(
        digits
            .iter()
            .enumerate()
            .map(|(index, digit)| KeyBinding::new(&format!("cmd-{digit}"), SelectTab(index), None)),
    );
}

/// The editor's share of the height above the results, at first and at
/// most and least.
const SPLIT: f32 = 0.5;
const SPLIT_RANGE: (f32, f32) = (0.15, 0.85);

/// The root view: the connection, the saved list, the query tabs, and how
/// the window is arranged. Everything it draws is derived from these.
pub struct Shell {
    appearance: Appearance,
    focus: FocusHandle,
    tabs: Vec<QueryTab>,
    /// Index into `tabs`; there is always at least one tab.
    active: usize,
    /// The number the next new tab is titled with.
    next_tab: u32,
    /// What a new tab's editor completes from: the sample, then the open
    /// connection's catalog.
    source: Source,
    link: Link,
    /// The tab that ran last on the connection, which owns its one cursor.
    cursor_owner: Option<u32>,
    /// Saved connections, most recently used first.
    saved: Vec<SavedConnection>,
    /// The connection screen, while it is open in the work area.
    form: Option<Form>,
    /// The section's list beside the rail; Cmd-B hides it.
    list_open: bool,
    /// While the divider between editor and results is held.
    dragging: bool,
    /// The History tab's list, shared by every query tab: history is the
    /// connection's, not a tab's.
    history: Entity<History>,
    _history_events: Subscription,
}

/// One query tab: its editor, its results, and its last run.
pub(super) struct QueryTab {
    /// Titles the tab ("Query 2") and finds it from its views' events.
    number: u32,
    editor: Entity<SqlEditor>,
    results: Entity<ResultGrid>,
    /// The statement running now and where it starts in the editor, so a
    /// finished run can be recorded and its error shown in place.
    running: Option<(Box<str>, usize)>,
    last: Option<LastRun>,
    /// The editor's share of the height, the results below.
    split: f32,
    /// What the results panel shows.
    panel: Panel,
    _events: [Subscription; 3],
}

/// The results panel's tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Panel {
    Result,
    History,
}

/// What the status bar says about a tab's last statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct LastRun {
    pub(super) took: Duration,
    pub(super) rows: Option<u64>,
    /// Rows came back and are read a page at a time: `took` is the first
    /// page's, and `rows` is known only once counted or all read.
    pub(super) paged: bool,
    pub(super) failed: bool,
}

struct Form {
    view: Entity<ConnectionForm>,
    _events: Subscription,
}

/// The connection the window works on. `saved` is the saved connection's
/// id, when it is one.
enum Link {
    None,
    Connecting {
        label: Box<str>,
        saved: Option<i64>,
        _task: Task<()>,
    },
    Open {
        label: Box<str>,
        saved: Option<i64>,
        connection: Box<Connection>,
    },
    Failed {
        label: Box<str>,
        saved: Option<i64>,
        message: Box<str>,
    },
}

impl Link {
    const fn saved(&self) -> Option<i64> {
        match self {
            Self::None => None,
            Self::Connecting { saved, .. }
            | Self::Open { saved, .. }
            | Self::Failed { saved, .. } => *saved,
        }
    }

    fn connection(&self) -> Option<&Connection> {
        match self {
            Self::Open { connection, .. } => Some(connection),
            _ => None,
        }
    }
}

impl std::fmt::Debug for Shell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shell")
            .field("appearance", &self.appearance)
            .field("tabs", &self.tabs.len())
            .field("active", &self.active)
            .finish_non_exhaustive()
    }
}

/// `SEQUELIZER_DEV_PG=host:port:user:database[:tls]`: a connection to open
/// at start, for development. `tls` is `off`, `require` or `verify` (the
/// default). The password is the Keychain's, under the account `dev`;
/// `SEQUELIZER_DEV_PASSWORD` overrides it for one run.
fn dev_target() -> Option<(Target, Password)> {
    let spec = std::env::var("SEQUELIZER_DEV_PG").ok()?;
    let mut parts = spec.split(':');
    let (host, port, user, database) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    let tls = match parts.next() {
        Some("off") => Tls::Off,
        Some("require") => Tls::Require,
        _ => Tls::VerifyFull,
    };
    let target = Target {
        host: host.into(),
        port: port.parse().ok()?,
        user: user.into(),
        database: database.into(),
        tls,
    };
    // SEQUELIZER_DEV_PASSWORD: empty for none; with SEQUELIZER_DEV_REMEMBER
    // set, stored in the Keychain once the server accepts it.
    let password = match std::env::var("SEQUELIZER_DEV_PASSWORD") {
        Err(_) => Password::Keychain("dev".into()),
        Ok(p) if p.is_empty() => Password::None,
        Ok(p) if std::env::var_os("SEQUELIZER_DEV_REMEMBER").is_some() => Password::Remember {
            account: "dev".into(),
            password: p.into(),
        },
        Ok(p) => Password::Given(p.into()),
    };
    Some((target, password))
}

impl Shell {
    /// A shell with one query tab, holding focus so window shortcuts reach
    /// it from anywhere inside.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let link = dev_target().map_or(Link::None, |(target, password)| {
            let label = format!(
                "{}@{}:{}/{}",
                target.user, target.host, target.port, target.database
            );
            Self::connect(target, password, label.into(), None, cx)
        });
        // The saved list arrives from the store's thread; until then the
        // list is empty. Detached on purpose: it ends by itself.
        let loading = cx.global::<Local>().ask(|store| store.connections());
        cx.spawn(async move |shell, cx| {
            if let Some(Ok(saved)) = loading.await {
                shell
                    .update(cx, |shell, cx| {
                        shell.saved = saved;
                        // SEQUELIZER_DEV_SAVED=<id>: opens that saved
                        // connection, as a click on it would. For
                        // development, never in normal use.
                        if let Some(id) = std::env::var("SEQUELIZER_DEV_SAVED")
                            .ok()
                            .and_then(|id| id.parse().ok())
                        {
                            shell.open_saved(id, cx);
                        }
                        cx.notify();
                    })
                    .ok();
            }
        })
        .detach();
        // SEQUELIZER_DEV_DARK: start dark, for screenshots without changing
        // the system's setting. For development, never in normal use.
        let appearance = if std::env::var_os("SEQUELIZER_DEV_DARK").is_some() {
            Appearance::Dark
        } else {
            Appearance::default()
        };
        let history = cx.new(|_| History::new(appearance));
        let history_events = cx.subscribe_in(
            &history,
            window,
            |shell, _, event: &HistoryEvent, window, cx| match event {
                HistoryEvent::Open(sql) => shell.new_tab(sql, window, cx),
            },
        );
        let mut shell = Self {
            history,
            _history_events: history_events,
            appearance,
            focus: cx.focus_handle(),
            tabs: Vec::new(),
            active: 0,
            next_tab: 1,
            source: sample::sample_source(),
            link,
            cursor_owner: None,
            saved: Vec::new(),
            form: None,
            list_open: true,
            dragging: false,
        };
        shell.new_tab(sample::SAMPLE_SQL, window, cx);
        shell
    }

    /// `SEQUELIZER_DEV_OPEN=<url>`: opens the connection screen with that
    /// URL typed in; `SEQUELIZER_DEV_PRESS=test|save|connect` then presses
    /// that button. For development and screenshots, never in normal use.
    pub fn dev_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(url) = std::env::var("SEQUELIZER_DEV_OPEN") else {
            return;
        };
        let press = std::env::var("SEQUELIZER_DEV_PRESS").ok();
        self.open_form(None, window, cx);
        if let Some(form) = &self.form {
            form.view
                .update(cx, |form, cx| form.drive(&url, press.as_deref(), cx));
        }
    }

    // ---- Tabs ----

    /// Opens a query tab holding `text` after the others, and shows it.
    fn new_tab(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let number = self.next_tab;
        self.next_tab += 1;
        let appearance = self.appearance;
        // Each editor holds the source; the catalog in it is shared.
        let source = self.source.clone();
        let editor = cx.new(|cx| {
            let mut editor = SqlEditor::new(text, cx);
            editor.set_source(source, cx);
            editor.set_appearance(appearance, cx);
            editor
        });
        let results = cx.new(|cx| {
            let mut results = ResultGrid::new(cx);
            results.set_appearance(appearance, cx);
            results
        });
        let run = cx.subscribe(
            &editor,
            move |shell, editor, event: &EditorEvent, cx| match event {
                EditorEvent::Run(range) => shell.run(number, &editor, range.clone(), cx),
            },
        );
        let finished = cx.subscribe_in(
            &results,
            window,
            move |shell, _, event: &ResultEvent, window, cx| match event {
                ResultEvent::Finished {
                    took,
                    rows,
                    paged,
                    error,
                } => {
                    let last = LastRun {
                        took: *took,
                        rows: *rows,
                        paged: *paged,
                        failed: error.is_some(),
                    };
                    shell.finished(number, last, error.as_ref(), cx);
                    shell.dev_second_tab(number, window, cx);
                }
                // The header's summary of the result changed.
                ResultEvent::Changed => cx.notify(),
            },
        );
        // The status bar shows the cursor's line and column.
        let moved = cx.observe(&editor, |_, _, cx| cx.notify());
        self.tabs.push(QueryTab {
            number,
            editor,
            results,
            running: None,
            last: None,
            split: SPLIT,
            panel: Panel::Result,
            _events: [run, finished, moved],
        });
        self.show_tab(self.tabs.len() - 1, window, cx);
    }

    /// Shows the tab at `index` and puts the cursor in its editor. The
    /// connection screen, if open, gives way.
    fn show_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        tab.editor.read(cx).focus_handle(cx).focus(window);
        self.active = index;
        self.form = None;
        cx.notify();
    }

    /// Closes the tab at `index`; closing the last one closes the window.
    /// A result still reading from the server gives its cursor back first.
    fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        if self.tabs.len() == 1 {
            window.remove_window();
            return;
        }
        let tab = self.tabs.remove(index);
        if self.cursor_owner == Some(tab.number) {
            self.cursor_owner = None;
            tab.results.update(cx, |results, cx| results.close(cx));
        }
        let active = if self.active > index || self.active >= self.tabs.len() {
            self.active.saturating_sub(1)
        } else {
            self.active
        };
        self.show_tab(active, window, cx);
    }

    fn tab_index(&self, number: u32) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.number == number)
    }

    fn active_tab(&self) -> Option<&QueryTab> {
        self.tabs.get(self.active)
    }

    // ---- The connection ----

    /// Opens a saved connection with its password from the Keychain.
    fn open_saved(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(saved) = self.saved.iter().find(|s| s.id == id) else {
            return;
        };
        // The target travels to the IO thread on its own.
        let target = Target {
            host: saved.host.clone(),
            port: saved.port,
            user: saved.user.clone(),
            database: saved.database.clone(),
            tls: saved.tls.into(),
        };
        let label = saved.name.clone();
        self.link = Self::connect(
            target,
            Password::Keychain(db::account_for(id)),
            label,
            Some(id),
            cx,
        );
        cx.global::<Local>().send(move |store| {
            // Only the order of the list depends on it.
            store.connection_used(id).ok();
        });
        cx.notify();
    }

    /// The open (or opening) connection's environment, when it is a saved
    /// one; it decides the colour the window is marked with.
    fn environment(&self) -> Option<Environment> {
        let id = self.link.saved()?;
        self.saved
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.environment)
    }

    /// Shows the connection screen in the work area: a new connection, or
    /// the saved one with `id`.
    fn open_form(&mut self, id: Option<i64>, window: &mut Window, cx: &mut Context<Self>) {
        // The form edits its own copy until it is saved.
        let editing = id.and_then(|id| self.saved.iter().find(|s| s.id == id).cloned());
        let appearance = self.appearance;
        let view = cx.new(|cx| ConnectionForm::new(editing, appearance, cx));
        view.read(cx).focus(window, cx);
        let events = cx.subscribe_in(&view, window, |shell, _, event: &FormEvent, window, cx| {
            shell.form_event(event, window, cx);
        });
        self.form = Some(Form {
            view,
            _events: events,
        });
        cx.notify();
    }

    fn form_event(&mut self, event: &FormEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            FormEvent::Cancelled => {}
            FormEvent::Saved(saved) => self.remember(saved),
            FormEvent::Opened { saved, connection } => {
                self.remember(saved);
                Self::load_catalog(connection, cx);
                self.link = Link::Open {
                    label: saved.name.clone(),
                    saved: Some(saved.id),
                    // A handle on the connection's task, not a new connection.
                    connection: connection.clone(),
                };
                self.cursor_owner = None;
            }
            FormEvent::Forgotten(id) => {
                self.saved.retain(|s| s.id != *id);
                if self.link.saved() == Some(*id) {
                    self.link = Link::None;
                }
            }
        }
        self.show_tab(self.active, window, cx);
    }

    /// Puts a saved connection first in the list, replacing an older copy.
    fn remember(&mut self, saved: &SavedConnection) {
        self.saved.retain(|s| s.id != saved.id);
        // The list keeps its own copy of what the form saved.
        self.saved.insert(0, saved.clone());
    }

    fn connect(
        target: Target,
        password: Password,
        label: Box<str>,
        saved: Option<i64>,
        cx: &Context<Self>,
    ) -> Link {
        let opening = Connection::open(cx.global::<Io>(), target, password);
        let task = cx.spawn(async move |this, cx| {
            let opened = opening.await;
            this.update(cx, |shell, cx| {
                // Superseded by another connect in the meantime.
                let (label, saved) = match &shell.link {
                    Link::Connecting { label, saved, .. } => (label.clone(), *saved),
                    _ => return,
                };
                shell.cursor_owner = None;
                shell.link = match opened {
                    Ok(connection) => {
                        Self::load_catalog(&connection, cx);
                        Link::Open {
                            label,
                            saved,
                            connection: Box::new(connection),
                        }
                    }
                    Err(error) => Link::Failed {
                        label,
                        saved,
                        message: error.to_string().into(),
                    },
                };
                shell.dev_run("SEQUELIZER_DEV_RUN", cx);
                cx.notify();
            })
            .ok();
        });
        Link::Connecting {
            label,
            saved,
            _task: task,
        }
    }

    /// `SEQUELIZER_DEV_RUN`: a statement put in the active tab's editor
    /// and run at once, the way Cmd-Enter would, for the grid bench and for
    /// trying results without typing. `SEQUELIZER_DEV_RUN2`: once that
    /// finishes, a second tab runs this one on the same connection.
    fn dev_run(&self, variable: &str, cx: &mut Context<Self>) {
        let (Some(_), Some(tab), Ok(sql)) = (
            self.link.connection(),
            self.active_tab(),
            std::env::var(variable),
        ) else {
            return;
        };
        tab.editor.update(cx, |editor, cx| {
            editor.replace_all(&sql, cx);
            editor.run_statement(cx);
        });
    }

    /// Completion moves from the sample to the real catalog once it is
    /// read, in every tab.
    fn load_catalog(connection: &Connection, cx: &Context<Self>) {
        let dialect = connection.capabilities().dialect;
        let reading = connection.catalog();
        cx.spawn(async move |shell, cx| {
            // Without the catalog, completion keeps the sample; nothing else waits on it.
            let Ok(catalog) = reading.await else { return };
            shell
                .update(cx, |shell, cx| {
                    shell.source = Source {
                        dialect,
                        catalog: std::sync::Arc::new(catalog),
                        search_path: vec!["public".into()],
                    };
                    for tab in &shell.tabs {
                        // Each editor holds the source; the catalog is shared.
                        let source = shell.source.clone();
                        tab.editor
                            .update(cx, |editor, cx| editor.set_source(source, cx));
                    }
                })
                .ok();
        })
        .detach();
    }

    // ---- Running ----

    fn run(
        &mut self,
        number: u32,
        editor: &Entity<SqlEditor>,
        range: std::ops::Range<usize>,
        cx: &mut Context<Self>,
    ) {
        let (Some(connection), Some(index)) = (self.link.connection(), self.tab_index(number))
        else {
            return;
        };
        // The connection holds one cursor: running here replaces the one
        // another tab is reading from, so that tab stops reading.
        if let Some(owner) = self.cursor_owner.filter(|owner| *owner != number)
            && let Some(other) = self.tab_index(owner).and_then(|i| self.tabs.get(i))
        {
            other.results.update(cx, ResultGrid::release);
        }
        self.cursor_owner = Some(number);
        // Copied: the editor's text is borrowed from `cx`, which running
        // needs, and the history entry keeps the statement as it ran.
        let sql: Box<str> = editor.read(cx).slice(range.clone()).into();
        let start = editor.read(cx).place(range.start);
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        tab.results
            .update(cx, |results, cx| results.run(connection, &sql, start, cx));
        tab.running = Some((sql, range.start));
        // A run shows its result, whatever the panel showed before.
        tab.panel = Panel::Result;
        cx.notify();
    }

    /// Records the run in history and shows an error where it was found.
    fn finished(
        &mut self,
        number: u32,
        last: LastRun,
        error: Option<&(Box<str>, Option<usize>)>,
        cx: &mut Context<Self>,
    ) {
        let owner = self.cursor_owner;
        let Some(tab) = self.tab_index(number).and_then(|i| self.tabs.get_mut(i)) else {
            return;
        };
        // Another tab ran after this one was queued: its statement has
        // already replaced this result's cursor.
        if owner != Some(number) {
            tab.results.update(cx, ResultGrid::release);
        }
        tab.last = Some(last);
        let (took, rows) = (last.took, last.rows);
        let Some((sql, offset)) = tab.running.take() else {
            return;
        };
        if let Some(at) = error.and_then(|(_, at)| *at) {
            tab.editor
                .update(cx, |editor, cx| editor.mark_error(offset + at, cx));
        }
        cx.notify();
        if let Link::Open {
            label, connection, ..
        } = &self.link
        {
            // Copied into the job: the store's thread outlives this call.
            let connection_label = label.clone();
            let database: Box<str> = connection.database().into();
            let error = error.map(|(message, _)| message.clone());
            let duration_ms = u32::try_from(took.as_millis()).unwrap_or(u32::MAX);
            cx.global::<Local>().send(move |store| {
                let ran = sequelizer_store::Ran {
                    scope: sequelizer_store::Scope {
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
                store.record(&ran).ok();
            });
            // The store's jobs run in order, so this reads the new entry.
            if self
                .active_tab()
                .is_some_and(|tab| tab.panel == Panel::History)
            {
                self.load_history(cx);
            }
        }
    }

    /// `SEQUELIZER_DEV_RUN2`: after the first tab's statement succeeds, a
    /// second tab runs this one on the same connection, which releases the
    /// first tab's rows. For development, never in normal use.
    fn dev_second_tab(&mut self, number: u32, window: &mut Window, cx: &mut Context<Self>) {
        let first_succeeded = number == 1
            && self.tabs.len() == 1
            && self
                .active_tab()
                .and_then(|tab| tab.last)
                .is_some_and(|last| !last.failed);
        if first_succeeded && std::env::var_os("SEQUELIZER_DEV_RUN2").is_some() {
            self.new_tab("", window, cx);
            self.dev_run("SEQUELIZER_DEV_RUN2", cx);
        }
    }

    // ---- Appearance and layout ----

    fn toggle_appearance(&mut self, cx: &mut Context<Self>) {
        self.appearance = self.appearance.toggled();
        let appearance = self.appearance;
        for tab in &self.tabs {
            tab.editor
                .update(cx, |e, cx| e.set_appearance(appearance, cx));
            tab.results
                .update(cx, |r, cx| r.set_appearance(appearance, cx));
        }
        if let Some(form) = &self.form {
            form.view
                .update(cx, |f, cx| f.set_appearance(appearance, cx));
        }
        self.history
            .update(cx, |h, cx| h.set_appearance(appearance, cx));
        cx.notify();
    }

    /// Shows the active tab's results or the connection's history.
    fn show_panel(&mut self, panel: Panel, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.panel = panel;
        }
        if panel == Panel::History {
            self.load_history(cx);
        }
        cx.notify();
    }

    /// Reads the open connection's history again.
    fn load_history(&self, cx: &mut Context<Self>) {
        if let Link::Open {
            label, connection, ..
        } = &self.link
        {
            let database = connection.database();
            self.history.update(cx, |h, cx| h.load(label, database, cx));
        }
    }

    /// Moves the divider to the mouse, while it is held.
    fn drag_divider(&mut self, event: &MouseMoveEvent, window: &Window, cx: &mut Context<Self>) {
        if !self.dragging {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            self.dragging = false;
            return;
        }
        // Everything above and below the editor and results.
        let top = size::TITLE_BAR + size::TABS + size::TOOLBAR;
        let bottom = f32::from(window.viewport_size().height) - size::STATUS;
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        tab.split = split_at(f32::from(event.position.y), top, bottom);
        cx.notify();
    }
}

/// The editor's share when the divider is at `y`, between the work area's
/// `top` and `bottom`, kept inside [`SPLIT_RANGE`].
fn split_at(y: f32, top: f32, bottom: f32) -> f32 {
    let height = bottom - top;
    let share = if height > 0.0 {
        (y - top) / height
    } else {
        SPLIT
    };
    if share.is_finite() {
        share.clamp(SPLIT_RANGE.0, SPLIT_RANGE.1)
    } else {
        SPLIT
    }
}

impl Render for Shell {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        let work = match &self.form {
            // The connection screen takes the work area while open.
            Some(form) => div()
                .flex_1()
                .min_w_0()
                .child(form.view.clone())
                .into_any_element(),
            None => self.work_area(palette, cx).into_any_element(),
        };
        div()
            .track_focus(&self.focus)
            .on_action(cx.listener(|shell, _: &NewTab, window, cx| {
                shell.new_tab("", window, cx);
            }))
            .on_action(cx.listener(|shell, _: &CloseTab, window, cx| {
                if shell.form.is_some() {
                    shell.show_tab(shell.active, window, cx);
                } else {
                    shell.close_tab(shell.active, window, cx);
                }
            }))
            .on_action(
                cx.listener(|shell, SelectTab(index): &SelectTab, window, cx| {
                    // Cmd-9 is the last tab, however many there are.
                    let index = if *index == 8 {
                        shell.tabs.len().saturating_sub(1)
                    } else {
                        *index
                    };
                    shell.show_tab(index, window, cx);
                }),
            )
            .on_action(cx.listener(|shell, _: &NextTab, window, cx| {
                let next = (shell.active + 1) % shell.tabs.len().max(1);
                shell.show_tab(next, window, cx);
            }))
            .on_action(cx.listener(|shell, _: &PreviousTab, window, cx| {
                let count = shell.tabs.len().max(1);
                let previous = (shell.active + count - 1) % count;
                shell.show_tab(previous, window, cx);
            }))
            .on_action(cx.listener(|shell, _: &ToggleList, _, cx| {
                shell.list_open = !shell.list_open;
                cx.notify();
            }))
            .on_action(
                cx.listener(|shell, _: &ToggleAppearance, _, cx| shell.toggle_appearance(cx)),
            )
            .on_action(cx.listener(|shell, _: &Cancel, _, cx| {
                if let (Some(connection), Some(tab)) = (shell.link.connection(), shell.active_tab())
                {
                    tab.results.read(cx).cancel(connection, cx);
                }
            }))
            .on_mouse_move(cx.listener(|shell, event: &MouseMoveEvent, window, cx| {
                shell.drag_divider(event, window, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|shell, _, _, cx| {
                    if shell.dragging {
                        shell.dragging = false;
                        cx.notify();
                    }
                }),
            )
            .size_full()
            .flex()
            .flex_col()
            .body()
            .child(self.title_bar(palette, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.rail(palette, cx))
                    .when(self.list_open, |row| row.child(self.list(palette, cx)))
                    .child(work),
            )
            .child(self.status_bar(palette, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_divider_follows_the_mouse_inside_its_range() {
        assert!((split_at(150.0, 100.0, 200.0) - 0.5).abs() < f32::EPSILON);
        assert!((split_at(0.0, 100.0, 200.0) - SPLIT_RANGE.0).abs() < f32::EPSILON);
        assert!((split_at(900.0, 100.0, 200.0) - SPLIT_RANGE.1).abs() < f32::EPSILON);
        // A window too short to have a work area keeps the default.
        assert!((split_at(50.0, 100.0, 100.0) - SPLIT).abs() < f32::EPSILON);
        assert!((split_at(f32::NAN, 100.0, 200.0) - SPLIT).abs() < f32::EPSILON);
    }
}
