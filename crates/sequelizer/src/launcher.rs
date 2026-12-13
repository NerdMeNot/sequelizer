//! The Connections window, from the design's `Connections`, `V_ConnEmpty`
//! and `FirstRun` boards: every saved connection grouped by environment,
//! one connection's details and where you left off, and the ways in for a
//! first run. New, Edit and Test open in this window; a connection opens
//! in its own window.

use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, Div, Entity, FocusHandle, Focusable,
    IntoElement, ParentElement, Render, SharedString, Styled, Subscription, Task, Window,
    WindowControlArea, div, prelude::*, px, rgb,
};
use sequelizer_engine::{AiAccess, TlsMode};
use sequelizer_store::{Environment, Group, HistoryEntry, SavedConnection, Scope};

use crate::assets::Icon;
use crate::checks::{TestEvent, TestScreen};
use crate::connections::{ConnectionForm, FormEvent, card, note_text};
use crate::db::{self, LocalServer};
use crate::field::{FieldEvent, TextField};
use crate::io::Io;
use crate::local::Local;
use crate::theme::size::{ICON, RADIUS, RADIUS_LARGE, RADIUS_SMALL, S1, S2, S3, S4, S6, TITLE_BAR};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind, caption, dot, icon};
use crate::units;
use crate::windows::{self, Opening};

/// What the window is asked to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// The list, as it was.
    List,
    /// A new connection; with a URL, typed into the URL tab.
    New(Option<Box<str>>),
    /// The URL tab, empty, for pasting.
    Paste,
    Edit(i64),
    /// Select it and open its window.
    Open(i64),
}

/// The list's width beside the details.
const LIST: f32 = 300.;
/// The details' widest: wider, lines grow too long to read.
const DETAIL_MAX: f32 = 1040.;
/// Recent statements under "Pick up where you left off".
const RECENT: u32 = 4;
/// The setting that says the Welcome screen was seen.
const WELCOMED: &str = "welcomed";

struct FormScreen {
    view: Entity<ConnectionForm>,
    _events: Subscription,
}

struct TestHolder {
    view: Entity<TestScreen>,
    _events: Subscription,
}

pub struct Launcher {
    appearance: Appearance,
    focus: FocusHandle,
    /// Saved connections, most recently used first; `None` until read.
    saved: Option<Vec<SavedConnection>>,
    /// The person's environments, in pipeline order, read with `saved`.
    environments: Vec<Environment>,
    /// The databases, by name, read with `saved`.
    groups: Vec<Group>,
    /// Whether the Welcome screen was seen; `None` until read.
    welcomed: Option<bool>,
    filter: Entity<TextField>,
    selected: Option<i64>,
    /// The selected connection's latest statements, for Pick up.
    recent: Vec<HistoryEntry>,
    form: Option<FormScreen>,
    test: Option<TestHolder>,
    /// Asked for before the list arrived.
    pending: Option<Ask>,
    /// Servers answering on this Mac, looked for while there is no saved
    /// connection yet.
    found: Found,
    /// The saved connections open in the window now.
    open: Vec<i64>,
    _filter_events: Subscription,
}

/// "Found on this Mac": not looked for, looking, or what answered.
enum Found {
    NotLooked,
    /// Kept so the look is not dropped; dropping it would stop it.
    Looking {
        _task: Task<()>,
    },
    Done(Vec<LocalServer>),
}

/// The command "Start a local one" offers to copy: PostgreSQL 17 in
/// Docker, listening on this Mac only.
const DOCKER_RUN: &str =
    "docker run -d -p 127.0.0.1:5432:5432 -e POSTGRES_PASSWORD=postgres postgres:17";

impl Focusable for Launcher {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl std::fmt::Debug for Launcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Launcher")
            .field("selected", &self.selected)
            .finish_non_exhaustive()
    }
}

impl Launcher {
    pub fn new(window: &Window, cx: &mut Context<Self>) -> Self {
        let appearance = if std::env::var_os("SEQUELIZER_DEV_DARK").is_some() {
            Appearance::Dark
        } else {
            Appearance::default()
        };
        let filter = cx.new(|cx| {
            let mut field = TextField::new("", cx).with_placeholder("Filter connections");
            field.set_appearance(appearance, cx);
            field
        });
        let filter_events = cx.subscribe(&filter, |_, _, event: &FieldEvent, cx| match event {
            FieldEvent::Changed => cx.notify(),
            FieldEvent::Submit => {}
        });
        let welcomed = cx
            .global::<Local>()
            .ask(|store| store.setting(WELCOMED).map(|v| v.is_some()));
        cx.spawn_in(window, async move |launcher, cx| {
            // A store that can't be read shows the Welcome screen once more.
            let welcomed = matches!(welcomed.await, Some(Ok(true)));
            launcher
                .update(cx, |launcher, cx| {
                    launcher.welcomed = Some(welcomed);
                    cx.notify();
                })
                .ok();
        })
        .detach();
        let launcher = Self {
            appearance,
            focus: cx.focus_handle(),
            saved: None,
            environments: Vec::new(),
            groups: Vec::new(),
            welcomed: None,
            filter,
            selected: None,
            recent: Vec::new(),
            form: None,
            test: None,
            pending: None,
            found: Found::NotLooked,
            open: Vec::new(),
            _filter_events: filter_events,
        };
        Self::reload(None, window, cx);
        launcher
    }

    /// Reads the saved list again, then selects `select` (or keeps the
    /// selection) and shows what was asked meanwhile.
    fn reload(select: Option<i64>, window: &Window, cx: &Context<Self>) {
        let loading = cx.global::<Local>().ask(|store| {
            Ok::<_, sequelizer_store::Error>((
                store.connections()?,
                store.environments()?,
                store.groups()?,
            ))
        });
        cx.spawn_in(window, async move |launcher, cx| {
            let (saved, environments, groups) = match loading.await {
                Some(Ok(read)) => read,
                // An unreadable file lists nothing; the store said why on stderr.
                _ => (Vec::new(), Vec::new(), Vec::new()),
            };
            launcher
                .update_in(cx, |launcher, window, cx| {
                    let keep = select.or(launcher.selected);
                    launcher.selected = keep
                        .filter(|id| saved.iter().any(|s| s.id == *id))
                        .or_else(|| saved.first().map(|s| s.id));
                    // Only while there is nothing saved: the first-run
                    // screen is the one that offers what was found.
                    if saved.is_empty() && matches!(launcher.found, Found::NotLooked) {
                        launcher.look_locally(cx);
                    }
                    launcher.saved = Some(saved);
                    launcher.environments = environments;
                    launcher.groups = groups;
                    if let Some(ask) = launcher.pending.take() {
                        launcher.show(ask, window, cx);
                    }
                    launcher.load_recent(cx);
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    /// Asks this Mac's local ports and sockets which answer as PostgreSQL.
    fn look_locally(&mut self, cx: &mut Context<Self>) {
        let looking = db::local_servers(cx.global::<Io>());
        let task = cx.spawn(async move |launcher, cx| {
            let found = looking.await;
            launcher
                .update(cx, |launcher, cx| {
                    launcher.found = Found::Done(found);
                    cx.notify();
                })
                // The window closed meanwhile: nobody to tell.
                .ok();
        });
        self.found = Found::Looking { _task: task };
        cx.notify();
    }

    /// Shows what `ask` names. Before the list has arrived it waits for it.
    pub fn show(&mut self, ask: Ask, window: &mut Window, cx: &mut Context<Self>) {
        let Some(saved) = &self.saved else {
            self.pending = Some(ask);
            return;
        };
        let find = |id: i64| saved.iter().find(|s| s.id == id).cloned();
        match ask {
            Ask::List => self.close_screens(window, cx),
            Ask::Open(id) => {
                self.selected = Some(id);
                self.close_screens(window, cx);
                self.load_recent(cx);
                self.open_window(cx);
            }
            Ask::New(url) => self.open_form(None, false, window, cx, |form, cx| {
                if let Some(url) = url {
                    // SEQUELIZER_DEV_PRESS: a button pressed once the URL
                    // is in. For development, never in normal use.
                    let press = std::env::var("SEQUELIZER_DEV_PRESS").ok();
                    form.drive(&url, press.as_deref(), cx);
                }
            }),
            Ask::Paste => self.open_form(None, false, window, cx, |form, cx| {
                form.drive("", None, cx);
            }),
            Ask::Edit(id) => {
                // The form edits its own copy until it is saved.
                let editing = find(id);
                self.open_form(editing, false, window, cx, |_, _| {});
            }
        }
        cx.notify();
    }

    fn close_screens(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.form = None;
        self.test = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn open_form(
        &mut self,
        editing: Option<SavedConnection>,
        copy: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut ConnectionForm, &mut Context<ConnectionForm>),
    ) {
        let appearance = self.appearance;
        // The form keeps its own list to pick from while it is open.
        let environments = self.environments.clone();
        let groups = self.groups.clone();
        let view = cx.new(|cx| {
            let mut form = ConnectionForm::new(editing, environments, groups, appearance, cx);
            if copy {
                form.make_copy(cx);
            }
            form
        });
        view.update(cx, |form, cx| form.focus(window, cx));
        let events = cx.subscribe_in(
            &view,
            window,
            |launcher, _, event: &FormEvent, window, cx| {
                launcher.form_event(event, window, cx);
            },
        );
        self.test = None;
        self.form = Some(FormScreen {
            // A handle: the launcher and the subscription both refer to it.
            view: view.clone(),
            _events: events,
        });
        // Once subscribed: `then` may press a button, which says so.
        view.update(cx, then);
        cx.notify();
    }

    fn form_event(&mut self, event: &FormEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            FormEvent::Cancelled => self.close_screens(window, cx),
            FormEvent::Saved(saved) => {
                self.close_screens(window, cx);
                Self::reload(Some(saved.id), window, cx);
            }
            FormEvent::Opened { saved, connection } => {
                // Its own window gets the open connection: a handle on the
                // connection's task and the form's copy of the settings.
                let opening = Opening::Open {
                    saved: saved.clone(),
                    connection: connection.clone(),
                };
                cx.defer(move |cx| {
                    windows::open_work(opening, cx);
                });
                self.close_screens(window, cx);
                Self::reload(Some(saved.id), window, cx);
            }
            FormEvent::Forgotten => {
                self.selected = None;
                self.close_screens(window, cx);
                Self::reload(None, window, cx);
            }
            FormEvent::Test => {
                // The request is the form's to give once; the test owns it.
                let Some(request) = self
                    .form
                    .as_ref()
                    .and_then(|form| form.view.update(cx, ConnectionForm::take_test))
                else {
                    return;
                };
                let appearance = self.appearance;
                let view = cx.new(|cx| TestScreen::start(request, appearance, cx));
                let events = cx.subscribe_in(
                    &view,
                    window,
                    |launcher, _, event: &TestEvent, window, cx| {
                        launcher.test_event(event, window, cx);
                    },
                );
                self.test = Some(TestHolder {
                    view,
                    _events: events,
                });
                cx.notify();
            }
        }
    }

    fn test_event(&mut self, event: &TestEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_ref().map(|f| f.view.clone()) else {
            return;
        };
        match event {
            TestEvent::Back => {
                self.test = None;
                form.update(cx, |form, cx| form.focus(window, cx));
            }
            TestEvent::SaveAndOpen => {
                self.test = None;
                form.update(cx, ConnectionForm::save_and_connect);
            }
            TestEvent::Trust {
                host,
                port,
                fingerprint,
            } => {
                // Copied into the job on the store's thread.
                let (host, port, fingerprint) = (host.clone(), *port, fingerprint.clone());
                cx.global::<Local>().send(move |store| {
                    // A key that couldn't be stored is asked about again.
                    store.trust_host_key(&host, port, &fingerprint).ok();
                });
                // The store's jobs run in order: the test reads the key.
                form.update(cx, ConnectionForm::test);
            }
            TestEvent::Retry => form.update(cx, ConnectionForm::test),
        }
        cx.notify();
    }

    fn load_recent(&self, cx: &Context<Self>) {
        let Some(saved) = self.selected_connection() else {
            return;
        };
        // The scope's names, copied for the store's thread.
        let (id, name, database) = (saved.id, saved.name.clone(), saved.database.clone());
        let reading = cx.global::<Local>().ask(move |store| {
            store.history(
                Scope {
                    connection: &name,
                    database: &database,
                },
                None,
                RECENT,
            )
        });
        cx.spawn(async move |launcher, cx| {
            let Some(Ok(recent)) = reading.await else {
                return;
            };
            launcher
                .update(cx, |launcher, cx| {
                    if launcher.selected == Some(id) {
                        launcher.recent = recent;
                        cx.notify();
                    }
                })
                .ok();
        })
        .detach();
    }

    fn selected_connection(&self) -> Option<&SavedConnection> {
        let id = self.selected?;
        self.saved.as_ref()?.iter().find(|s| s.id == id)
    }

    fn select(&mut self, id: i64, cx: &mut Context<Self>) {
        if self.selected != Some(id) {
            self.selected = Some(id);
            self.recent.clear();
            self.load_recent(cx);
            cx.notify();
        }
    }

    /// A recent statement, clicked: its connection's window, with the
    /// statement in a new tab, unrun.
    fn pick_up_at(&self, index: usize, cx: &mut Context<Self>) {
        let (Some(saved), Some(entry)) = (self.selected_connection(), self.recent.get(index))
        else {
            return;
        };
        // The window keeps its own copies of the settings and the text.
        let (saved, sql) = (saved.clone(), entry.sql.clone());
        cx.defer(move |cx| windows::open_saved(saved, Some(sql), cx));
    }

    /// Opens saved connection `id`, or shows it if it is open.
    fn open_id(&self, id: i64, cx: &mut Context<Self>) {
        let Some(saved) = self
            .saved
            .as_deref()
            .and_then(|all| all.iter().find(|s| s.id == id))
        else {
            return;
        };
        // The workspace keeps its own copy of the settings.
        let saved = saved.clone();
        cx.defer(move |cx| windows::open_saved(saved, None, cx));
    }

    fn open_window(&self, cx: &mut Context<Self>) {
        if let Some(saved) = self.selected_connection() {
            // The window keeps its own copy of the settings.
            let saved = saved.clone();
            cx.defer(move |cx| windows::open_saved(saved, None, cx));
        }
    }

    fn welcome_done(&mut self, cx: &mut Context<Self>) {
        cx.global::<Local>().send(|store| {
            // Unsaved, the Welcome screen shows once more next time.
            store.set_setting(WELCOMED, "1").ok();
        });
        self.welcomed = Some(true);
        cx.notify();
    }

    fn toggle_appearance(&mut self, cx: &mut Context<Self>) {
        let appearance = self.appearance.toggled();
        self.set_look(appearance, cx);
        cx.emit(crate::frame::PageEvent::Looked(appearance));
    }

    /// The saved connections open in the window now, marked in the list.
    pub fn set_open(&mut self, open: Vec<i64>, cx: &mut Context<Self>) {
        self.open = open;
        cx.notify();
    }

    /// Light or dark, for the list, the form and the test.
    pub fn set_look(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        self.filter
            .update(cx, |field, cx| field.set_appearance(appearance, cx));
        if let Some(form) = &self.form {
            form.view
                .update(cx, |form, cx| form.set_appearance(appearance, cx));
        }
        if let Some(test) = &self.test {
            test.view
                .update(cx, |test, cx| test.set_appearance(appearance, cx));
        }
        cx.notify();
    }
}

impl Render for Launcher {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        let body: AnyElement = if let Some(test) = &self.test {
            test.view.clone().into_any_element()
        } else if let Some(form) = &self.form {
            form.view.clone().into_any_element()
        } else {
            match (&self.saved, self.welcomed) {
                (None, _) | (_, None) => div().into_any_element(),
                (Some(_), Some(false)) => Self::welcome(palette, cx).into_any_element(),
                (Some(saved), Some(true)) if saved.is_empty() => {
                    self.first_database(palette, cx).into_any_element()
                }
                (Some(_), Some(true)) => div()
                    .size_full()
                    .flex()
                    .child(self.list(palette, cx))
                    .child(self.detail(palette, cx))
                    .into_any_element(),
            }
        };
        div()
            .ui()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.input))
            .text_color(rgb(palette.work_text))
            .body()
            .child(self.title_bar(palette, cx))
            .child(div().flex_1().min_h_0().child(body))
    }
}

impl Launcher {
    /// The window's bar: where you are, the way back, and light or dark.
    fn title_bar(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let (look, look_label) = match self.appearance {
            Appearance::Light => (Icon::Moon, "Dark"),
            Appearance::Dark => (Icon::Sun, "Light"),
        };
        let left: AnyElement = match (&self.form, &self.test) {
            (Some(form), Some(_)) => {
                let title = form.view.read(cx).title();
                Button::new("bar-back", title)
                    .kind(Kind::Quiet)
                    .icon(Icon::ChevronLeft)
                    .small()
                    .render(palette)
                    .on_click(cx.listener(|launcher, _, window, cx| {
                        launcher.test = None;
                        if let Some(form) = &launcher.form {
                            form.view.update(cx, |form, cx| form.focus(window, cx));
                        }
                        cx.notify();
                    }))
                    .into_any_element()
            }
            (Some(_), None) => Button::new("bar-back", "Connections")
                .kind(Kind::Quiet)
                .icon(Icon::ChevronLeft)
                .small()
                .render(palette)
                .on_click(cx.listener(|launcher, _, window, cx| launcher.close_screens(window, cx)))
                .into_any_element(),
            _ => div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(div().semibold().child("Sequelizer"))
                .child(div().text_color(rgb(palette.muted)).child("· Connections"))
                .into_any_element(),
        };
        let middle = match (&self.form, &self.test) {
            (Some(_), Some(_)) => Some("Test"),
            (Some(form), None) => Some(form.view.read(cx).title()),
            _ => None,
        };
        div()
            .id("launcher-bar")
            .window_control_area(WindowControlArea::Drag)
            .on_click(cx.listener(|_, event: &ClickEvent, window, _| {
                if event.click_count() == 2 {
                    window.titlebar_double_click();
                }
            }))
            .h(px(TITLE_BAR))
            .flex_none()
            .flex()
            .items_center()
            // The traffic lights, which the system draws, and room after.
            .pl(px(80.))
            .pr(px(S3))
            .bg(rgb(palette.title_bar))
            .border_b_1()
            .border_color(rgb(palette.border))
            .text_color(rgb(palette.title_text))
            .child(div().flex_1().flex().child(left))
            .children(middle.map(|title| div().semibold().child(title)))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .justify_end()
                    .gap(px(S2))
                    .child(
                        Button::new("settings", "Settings")
                            .keys("⌘,")
                            .small()
                            .render(palette)
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(crate::ShowSettings), cx);
                            }),
                    )
                    .child(
                        Button::new("look", look_label)
                            .icon(look)
                            .small()
                            .render(palette)
                            .on_click(
                                cx.listener(|launcher, _, _, cx| launcher.toggle_appearance(cx)),
                            ),
                    ),
            )
    }

    /// Where environment `id` is in the pipeline; an unknown one last.
    fn pipeline_position(&self, id: i64) -> usize {
        self.environments
            .iter()
            .position(|e| e.id == id)
            .unwrap_or(usize::MAX)
    }

    /// A database's environments, in pipeline order, replicas after.
    fn members(&self, group: i64) -> Vec<&SavedConnection> {
        let mut members: Vec<&SavedConnection> = self
            .saved
            .as_deref()
            .unwrap_or_default()
            .iter()
            .filter(|s| s.group.id == group)
            .collect();
        members.sort_by_key(|s| (s.replica, self.pipeline_position(s.environment.id)));
        members
    }

    /// The list: what is open in the window now, then the databases, the
    /// most recently used first, each with its environments; filtered as
    /// typed.
    fn list(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let words = self.filter.read(cx).text().trim().to_lowercase();
        let now = now();
        let saved = self.saved.as_deref().unwrap_or_default();
        let matches = |s: &SavedConnection| {
            words.is_empty()
                || [&s.name, &s.host, &s.database, &s.environment.name]
                    .iter()
                    .any(|text| text.to_lowercase().contains(&words))
                || s.group.name.to_lowercase().contains(&words)
        };
        let databases = saved.iter().fold(Vec::<&Group>::new(), |mut found, s| {
            if !found.iter().any(|g| g.id == s.group.id)
                && saved.iter().any(|m| m.group.id == s.group.id && matches(m))
            {
                found.push(&s.group);
            }
            found
        });
        let open: Vec<&SavedConnection> =
            saved.iter().filter(|s| self.open.contains(&s.id)).collect();
        let open_now = (!open.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(section("Open now", palette))
                .children(open.into_iter().map(|s| Self::open_row(s, palette, cx)))
        });
        let nothing = databases.is_empty().then(|| {
            div()
                .p(px(S2))
                .small()
                .text_color(rgb(palette.muted))
                .child("No database matches.")
        });
        div()
            .w(px(LIST))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.tree))
            .border_r_1()
            .border_color(rgb(palette.border))
            .child(div().p(px(S3)).flex().flex_col().child(self.filter.clone()))
            .child(
                div()
                    .id("connection-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(S2))
                    .flex()
                    .flex_col()
                    .gap(px(S2))
                    .children(open_now)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(section("Databases", palette))
                            .children(
                                databases
                                    .into_iter()
                                    .map(|group| self.database_row(group, now, palette, cx)),
                            )
                            .children(nothing),
                    ),
            )
            .child(
                div().p(px(S3)).flex().flex_col().child(
                    div()
                        .id("new-connection")
                        .w_full()
                        .h(px(32.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .rounded(px(RADIUS))
                        .border_1()
                        .border_dashed()
                        .border_color(rgb(palette.strong))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(palette.hover_side)))
                        .medium()
                        .child(icon(Icon::Plus, ICON, palette.muted))
                        .child("New connection")
                        .on_click(cx.listener(|launcher, _, window, cx| {
                            launcher.show(Ask::New(None), window, cx);
                        })),
                ),
            )
    }

    /// A connection open in the window: pressed, the window shows it.
    fn open_row(saved: &SavedConnection, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let id = saved.id;
        div()
            .id(("open", u64::try_from(id).unwrap_or_default()))
            .flex()
            .items_center()
            .gap(px(S2))
            .px(px(10.))
            .h(px(30.))
            .rounded(px(RADIUS))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(palette.hover_side)))
            .on_click(cx.listener(move |launcher, _, _, cx| launcher.open_id(id, cx)))
            .child(dot(palette.ok, 7.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .medium()
                    .child(SharedString::from(saved.group.name.to_string())),
            )
            .child(env_tag(saved, palette))
            .into_any_element()
    }

    /// A database: its name, when it was last used, and its environments
    /// as pills, each pressed to open it. The row pressed shows the
    /// database beside the list.
    fn database_row(
        &self,
        group: &Group,
        now: u64,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let members = self.members(group.id);
        let picked = self
            .selected_connection()
            .is_some_and(|s| s.group.id == group.id);
        let last = members
            .iter()
            .filter_map(|s| s.last_used_at)
            .max()
            .and_then(|at| u64::try_from(at).ok())
            .map(|at| units::ago(now, at));
        // The environment last used is the one shown when the row is pressed.
        let first = members.iter().max_by_key(|s| s.last_used_at).map(|s| s.id);
        let pills = members.iter().map(|member| {
            let id = member.id;
            let open = self.open.contains(&id);
            let color = palette.hue(member.environment.hue);
            div()
                .id(("pill", u64::try_from(id).unwrap_or_default()))
                .flex()
                .items_center()
                .gap(px(5.))
                .px(px(6.))
                .h(px(20.))
                .rounded(px(RADIUS_SMALL))
                .border_1()
                .border_color(rgb(if open { palette.ok } else { palette.border }))
                .bg(rgb(palette.work))
                .cursor_pointer()
                .hover(|s| s.border_color(rgb(color)))
                .caption()
                .child(dot(color, 6.))
                .child(SharedString::from(member.environment.name.to_string()))
                .when(member.replica, |d| {
                    d.child(div().text_color(rgb(palette.muted)).child("replica"))
                })
                .tooltip(crate::ui::tip(
                    if open { "Show it" } else { "Open it" },
                    None,
                    self.appearance,
                ))
                .on_click(cx.listener(move |launcher, _, _, cx| {
                    cx.stop_propagation();
                    launcher.select(id, cx);
                    launcher.open_id(id, cx);
                }))
        });
        div()
            .id(("database", u64::try_from(group.id).unwrap_or_default()))
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(10.))
            .py(px(S2))
            .rounded(px(RADIUS))
            .cursor_pointer()
            .when(picked, |d| d.bg(rgb(palette.chip)))
            .when(!picked, |d| d.hover(|s| s.bg(rgb(palette.hover_side))))
            .on_click(cx.listener(move |launcher, event: &ClickEvent, _, cx| {
                if let Some(id) = first {
                    launcher.select(id, cx);
                    // A double click opens it, as in Finder.
                    if event.click_count() == 2 {
                        launcher.open_id(id, cx);
                    }
                }
            }))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(S2))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .semibold()
                            .when(picked, |d| d.text_color(rgb(palette.accent)))
                            .child(SharedString::from(group.name.to_string())),
                    )
                    .children(
                        last.map(|ago| div().caption().text_color(rgb(palette.muted)).child(ago)),
                    ),
            )
            .child(div().flex().flex_wrap().gap(px(S1)).children(pills))
            .into_any_element()
    }

    /// The selected database: its environments, each with how it is
    /// reached and what the assistant may do there, and what was last
    /// done on the one picked.
    fn detail(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let body = div()
            .id("connection-detail")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll();
        let Some(saved) = self.selected_connection() else {
            return body.child(
                div()
                    .p(px(S6))
                    .text_color(rgb(palette.muted))
                    .child("Pick a database on the left."),
            );
        };
        let members = self.members(saved.group.id);
        let environments = members.iter().filter(|s| !s.replica).count();
        let replicas = members.len() - environments;
        let about = match (environments, replicas) {
            (1, 0) => "One environment. Add staging or production to it, and they share what is learned here.".to_owned(),
            (n, 0) => format!("{n} environments, sharing knowledge, saved SQL and history."),
            (n, r) => format!(
                "{n} environment{} and {r} replica{}, sharing knowledge, saved SQL and history.",
                if n == 1 { "" } else { "s" },
                if r == 1 { "" } else { "s" }
            ),
        };
        let cards: Vec<AnyElement> = members
            .iter()
            .map(|member| self.environment_card(member, member.id == saved.id, palette, cx))
            .collect();
        body.child(
            div()
                .w_full()
                .max_w(px(DETAIL_MAX))
                .px(px(28.))
                .py(px(S6))
                .flex()
                .flex_col()
                .gap(px(S4))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(S1))
                        .child(div().headline().child(saved.group.name.to_string()))
                        .child(div().small().text_color(rgb(palette.muted)).child(about)),
                )
                .child(div().flex().flex_col().gap(px(S2)).children(cards))
                .child(self.pick_up(saved, palette, cx)),
        )
    }

    /// One environment of the database: its colour and name, how it is
    /// reached, and its actions. Pressed, it is the one picked.
    fn environment_card(
        &self,
        saved: &SavedConnection,
        picked: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = saved.id;
        let open = self.open.contains(&id);
        let color = palette.hue(saved.environment.hue);
        let (go, go_label) = if open {
            ("show", "Show")
        } else {
            ("open", "Open")
        };
        div()
            .id(("environment", u64::try_from(id).unwrap_or_default()))
            .flex()
            .items_center()
            .gap(px(14.))
            .p(px(S3))
            .pl(px(S3))
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(if picked {
                palette.strong
            } else {
                palette.border
            }))
            .bg(rgb(palette.work))
            .cursor_pointer()
            .on_click(cx.listener(move |launcher, event: &ClickEvent, _, cx| {
                launcher.select(id, cx);
                if event.click_count() == 2 {
                    launcher.open_id(id, cx);
                }
            }))
            .child(div().w(px(4.)).h(px(40.)).rounded(px(2.)).bg(rgb(color)))
            .child(environment_words(saved, open, palette))
            .child(
                Button::new(("edit", u64::try_from(id).unwrap_or_default()), "Edit")
                    .kind(Kind::Quiet)
                    .small()
                    .render(palette)
                    .on_click(cx.listener(move |launcher, _, window, cx| {
                        cx.stop_propagation();
                        launcher.show(Ask::Edit(id), window, cx);
                    })),
            )
            .child(
                Button::new(
                    ("duplicate", u64::try_from(id).unwrap_or_default()),
                    "Duplicate",
                )
                .kind(Kind::Quiet)
                .small()
                .render(palette)
                .on_click(cx.listener(move |launcher, _, window, cx| {
                    cx.stop_propagation();
                    // The form edits its own copy until it is saved.
                    let original = launcher
                        .saved
                        .as_deref()
                        .and_then(|all| all.iter().find(|s| s.id == id))
                        .cloned();
                    launcher.open_form(original, true, window, cx, |_, _| {});
                })),
            )
            .child(
                Button::new((go, u64::try_from(id).unwrap_or_default()), go_label)
                    .kind(if picked {
                        Kind::Primary
                    } else {
                        Kind::Secondary
                    })
                    .small()
                    .render(palette)
                    .on_click(cx.listener(move |launcher, _, _, cx| {
                        cx.stop_propagation();
                        launcher.open_id(id, cx);
                    })),
            )
            .into_any_element()
    }

    /// "Pick up where you left off": the latest statements on it.
    fn pick_up(
        &self,
        saved: &SavedConnection,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let now = now();
        let rows = self.recent.iter().enumerate().map(|(index, entry)| {
            let first = entry
                .sql
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or_default()
                .trim();
            let when = u64::try_from(entry.ran_at).map_or_default(|at| units::ago(now, at));
            div()
                .id(("recent", index))
                .flex()
                .items_center()
                .gap(px(S3))
                .py(px(10.))
                .px(px(S2))
                .mx(px(-S2))
                .rounded(px(RADIUS_SMALL))
                .border_t_1()
                .border_color(rgb(palette.line))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(palette.hover)))
                .on_click(cx.listener(move |launcher, _, _, cx| launcher.pick_up_at(index, cx)))
                .child(icon(Icon::Code, ICON, palette.muted))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .mono()
                        // Shown text is owned by the element.
                        .child(SharedString::from(first.to_owned())),
                )
                .child(div().small().text_color(rgb(palette.muted)).child(when))
        });
        let empty = self.recent.is_empty().then(|| {
            note_text(
                palette,
                "Nothing yet: statements you run on this connection show here.",
            )
        });
        card(palette)
            .gap(px(S2))
            .child(
                div()
                    .flex()
                    .child(div().flex_1().semibold().child(format!(
                        "Pick up where you left off on {}",
                        saved.environment.name
                    )))
                    .child(
                        div()
                            .small()
                            .text_color(rgb(palette.muted))
                            .child("from Sequelizer’s history on this Mac"),
                    ),
            )
            .children(rows)
            .children(empty)
    }

    /// No saved connection yet: the ways in (`V_ConnEmpty`).
    fn first_database(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let way = |id: &'static str, title: &'static str, ask: Ask, words: AnyElement| {
            div()
                .id(id)
                .flex_1()
                .min_w_0()
                .p(px(S4))
                .flex()
                .flex_col()
                .gap(px(S1))
                .rounded(px(RADIUS_LARGE))
                .border_1()
                .border_color(rgb(palette.border))
                .bg(rgb(palette.work))
                .cursor_pointer()
                .hover(|s| s.border_color(rgb(palette.accent)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .when(id == "first-new", |d| {
                            d.child(icon(Icon::Plus, ICON, palette.work_text))
                        })
                        .child(div().semibold().child(title)),
                )
                .child(words)
                .on_click(cx.listener(move |launcher, _, window, cx| {
                    launcher.show(ask.clone(), window, cx);
                }))
        };
        div().size_full().flex().justify_center().pt(px(160.)).child(
            div()
                .w(px(720.))
                .flex()
                .flex_col()
                .gap(px(S4))
                .child(div().headline().child("Connect to your first database"))
                .child(
                    div()
                        .text_color(rgb(palette.muted))
                        .child("Sequelizer works with PostgreSQL 14 or newer. Your password goes to the macOS Keychain; nothing about the connection leaves this Mac."),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(S3))
                        .child(way(
                            "first-new",
                            "New connection",
                            Ask::New(None),
                            div()
                                .small()
                                .text_color(rgb(palette.muted))
                                .child("Host, port and user. TLS and SSH if you need them.")
                                .into_any_element(),
                        ))
                        .child(way(
                            "first-url",
                            "Paste a URL",
                            Ask::Paste,
                            div()
                                .mono()
                                .text_color(rgb(palette.muted))
                                .child("postgres://user@host:5432/db")
                                .into_any_element(),
                        )),
                )
                .child(Self::docker(palette, cx))
                .child(self.found_here(palette, cx)),
        )
    }

    /// "Start a local one": the Docker command to copy. Sequelizer does not
    /// run it; once it is running it shows under Found on this Mac.
    fn docker(palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        div()
            .p(px(S4))
            .flex()
            .flex_col()
            .gap(px(S2))
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.work))
            .child(div().semibold().child("Start a local one"))
            .child(
                div()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child("With Docker running, this starts PostgreSQL 17 that only this Mac can reach. Then Look again, below."),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .px(px(S2))
                            .py(px(S1))
                            .rounded(px(RADIUS))
                            .bg(rgb(palette.input))
                            .mono()
                            .small()
                            .truncate()
                            .child(DOCKER_RUN),
                    )
                    .child(
                        Button::new("copy-docker", "Copy")
                            .kind(Kind::Secondary)
                            .render(palette)
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    DOCKER_RUN.to_owned(),
                                ));
                            })),
                    ),
            )
    }

    /// Servers that answered on this Mac, each with Use it: the new
    /// connection screen with its address typed in.
    fn found_here(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let heading =
            div()
                .flex()
                .items_center()
                .gap(px(S2))
                .child(div().semibold().child("Found on this Mac"))
                .child(
                    div().flex_1().small().text_color(rgb(palette.muted)).child(
                        "Ports 5432 to 5439 and the sockets in /tmp; nothing is sent anywhere",
                    ),
                )
                .child(
                    Button::new("look-again", "Look again")
                        .kind(Kind::Quiet)
                        .small()
                        .render(palette)
                        .on_click(cx.listener(|launcher, _, _, cx| launcher.look_locally(cx))),
                );
        let note = |text: &'static str| {
            div()
                .h(px(ROW))
                .flex()
                .items_center()
                .small()
                .text_color(rgb(palette.muted))
                .child(text)
                .into_any_element()
        };
        let rows: Vec<AnyElement> = match &self.found {
            Found::NotLooked | Found::Looking { .. } => vec![note("Looking…")],
            Found::Done(found) if found.is_empty() => {
                vec![note("No PostgreSQL is answering here.")]
            }
            Found::Done(found) => found
                .iter()
                .map(|server| found_row(*server, palette, cx))
                .collect(),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S1))
            .child(heading)
            .children(rows)
    }

    /// The first run (`FirstRun`): what Sequelizer is, once.
    fn welcome(palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let point = |title: &'static str, words: &'static str| {
            div()
                .flex_1()
                .min_w_0()
                .p(px(14.))
                .flex()
                .flex_col()
                .gap(px(2.))
                .rounded(px(RADIUS_LARGE))
                .border_1()
                .border_color(rgb(palette.border))
                .child(div().semibold().child(title))
                .child(div().small().text_color(rgb(palette.muted)).child(words))
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(S4))
            .child(
                div()
                    .w(px(840.))
                    .p(px(36.))
                    .flex()
                    .flex_col()
                    .gap(px(18.))
                    .rounded(px(14.))
                    .border_1()
                    .border_color(rgb(palette.border))
                    .bg(rgb(palette.work))
                    .child(div().headline().child("Sequelizer"))
                    .child(
                        div()
                            .title()
                            .font_weight(crate::theme::ty::REGULAR)
                            .text_color(rgb(palette.muted))
                            .child("A fast, native database app, PostgreSQL first. It reads your database the way a careful DBA would: catalog first, rows only when you ask, and it shows its working."),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(S3))
                            .child(point(
                                "Native and light",
                                "Starts fast and stays small: drawn by the GPU, not a browser.",
                            ))
                            .child(point(
                                "Safe on production",
                                "Red when it matters. The assistant only suggests SQL there.",
                            ))
                            .child(point(
                                "AI if you want it",
                                "Your own key or a local model. Optional, and off until you choose.",
                            )),
                    )
                    .child(
                        div().flex().justify_end().child(
                            Button::new("get-started", "Get started")
                                .kind(Kind::Primary)
                                .render(palette)
                                .on_click(cx.listener(|launcher, _, _, cx| launcher.welcome_done(cx))),
                        ),
                    ),
            )
            .child(
                div()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(format!(
                        "Version {} · macOS · Apple silicon and Intel",
                        env!("CARGO_PKG_VERSION")
                    )),
            )
    }
}

/// Seconds since 1970, for "2 h ago".
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// The height of a row under Found on this Mac.
const ROW: f32 = 28.;

/// One server found here: where it answered, and Use it when it can be
/// reached over TCP (Sequelizer connects over TCP, not sockets).
fn found_row(server: LocalServer, palette: &Palette, cx: &Context<Launcher>) -> AnyElement {
    let port = server.port;
    let how = match (server.tcp, server.socket) {
        (true, true) => "TCP and socket",
        (true, false) => "TCP",
        _ => "socket only: Sequelizer connects over TCP (listen_addresses)",
    };
    div()
        .id(("found", usize::from(port)))
        .h(px(ROW))
        .flex()
        .items_center()
        .gap(px(S2))
        .child(dot(palette.ok, 7.))
        .child(div().mono().child(format!("127.0.0.1:{port}")))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .small()
                .text_color(rgb(palette.muted))
                .child(how),
        )
        .when(server.tcp, |d| {
            d.child(
                Button::new(("use-found", usize::from(port)), "Use it")
                    .kind(Kind::Secondary)
                    .small()
                    .render(palette)
                    .on_click(cx.listener(move |launcher, _, window, cx| {
                        launcher.show(Ask::New(Some(found_url(port).into())), window, cx);
                    })),
            )
        })
        .into_any_element()
}

/// A local server's URL, with this Mac's user name: Postgres.app and
/// Homebrew make a role of that name.
fn found_url(port: u16) -> String {
    let user = std::env::var("USER").unwrap_or_default();
    if user.is_empty() {
        format!("postgres://127.0.0.1:{port}/postgres")
    } else {
        format!("postgres://{user}@127.0.0.1:{port}/postgres")
    }
}

/// A heading over a part of the list.
fn section(title: &'static str, palette: &Palette) -> Div {
    div()
        .px(px(10.))
        .pt(px(S2))
        .pb(px(2.))
        .child(caption(title, palette))
}

/// A connection's environment, as a small coloured tag.
fn env_tag(saved: &SavedConnection, palette: &Palette) -> Div {
    let color = palette.hue(saved.environment.hue);
    div()
        .flex()
        .items_center()
        .gap(px(5.))
        .caption()
        .text_color(rgb(palette.muted))
        .child(dot(color, 6.))
        .child(SharedString::from(saved.environment.name.to_string()))
}

/// An environment card's words: its name, how it is reached, and what the
/// assistant may do there.
fn environment_words(saved: &SavedConnection, open: bool, palette: &Palette) -> Div {
    // The connection's own name, only where it says more than the
    // environment's and the database's.
    let own_name = (*saved.name != *saved.environment.name && *saved.name != *saved.group.name)
        .then(|| saved.name.to_string());
    let server = match &saved.server_version {
        Some(version) => format!("{} {version}", saved.engine.display_name()),
        None => saved.engine.display_name().to_owned(),
    };
    let route = saved
        .route
        .as_ref()
        .map(|route| format!("through {}@{}", route.user, route.host));
    let address = format!(
        "{}@{}:{}/{}",
        saved.user, saved.host, saved.port, saved.database
    );
    let tls = match saved.tls {
        TlsMode::Off => "no TLS",
        TlsMode::Require => "TLS, certificate unchecked",
        TlsMode::Verify => "TLS verified",
    };
    let how = [Some(server), Some(tls.to_owned()), route]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
    let assistant = match saved.ai_access {
        AiAccess::SuggestOnly => "Assistant suggests SQL and runs nothing",
        AiAccess::Read => "Assistant may run reads, in a read-only session",
        AiAccess::DraftWrites => "Assistant drafts writes; each waits for your approval",
    };
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(S2))
                .child(div().semibold().child(saved.environment.name.to_string()))
                .when(saved.replica, |d| {
                    d.child(
                        div()
                            .small()
                            .text_color(rgb(palette.muted))
                            .child("replica"),
                    )
                })
                .children(
                    own_name.map(|name| div().small().text_color(rgb(palette.muted)).child(name)),
                )
                .when(open, |d| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(S1))
                            .small()
                            .text_color(rgb(palette.ok))
                            .child(dot(palette.ok, 6.))
                            .child("open"),
                    )
                }),
        )
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(px(S2))
                .small()
                .text_color(rgb(palette.muted))
                .child(div().min_w_0().truncate().mono().child(address))
                .child(div().flex_none().child(how)),
        )
        .child(
            div()
                .small()
                .text_color(rgb(palette.muted))
                .child(assistant),
        )
}
