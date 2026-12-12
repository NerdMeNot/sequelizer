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
use sequelizer_engine::AiAccess;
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
                cx.defer(move |cx| windows::open_work(opening, cx).detach());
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
        let appearance = match self.appearance {
            Appearance::Light => Appearance::Dark,
            Appearance::Dark => Appearance::Light,
        };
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
                div().flex_1().flex().justify_end().child(
                    Button::new("look", look_label)
                        .icon(look)
                        .small()
                        .render(palette)
                        .on_click(cx.listener(|launcher, _, _, cx| launcher.toggle_appearance(cx))),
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

    /// Saved connections by database, filtered as typed.
    fn list(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let words = self.filter.read(cx).text().trim().to_lowercase();
        let open: Vec<i64> = windows::open_ids(cx).collect();
        let now = now();
        let saved = self.saved.as_deref().unwrap_or_default();
        let matches = |s: &&SavedConnection| {
            words.is_empty()
                || [&s.name, &s.host, &s.database]
                    .iter()
                    .any(|text| text.to_lowercase().contains(&words))
                || s.group.name.to_lowercase().contains(&words)
        };
        // Databases, the most recently used first; in each, its
        // environments in pipeline order, replicas after.
        let databases = saved.iter().fold(Vec::<&Group>::new(), |mut found, s| {
            if !found.iter().any(|g| g.id == s.group.id) {
                found.push(&s.group);
            }
            found
        });
        let groups = databases.into_iter().filter_map(|group| {
            let mut members: Vec<&SavedConnection> = saved
                .iter()
                .filter(|s| s.group.id == group.id)
                .filter(matches)
                .collect();
            members.sort_by_key(|s| (s.replica, self.pipeline_position(s.environment.id)));
            let rows: Vec<AnyElement> = members
                .into_iter()
                .map(|s| self.row(s, open.contains(&s.id), now, palette, cx))
                .collect();
            (!rows.is_empty()).then(|| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .px(px(S2))
                            .pt(px(S3))
                            .pb(px(S1))
                            .child(caption(&group.name, palette)),
                    )
                    .children(rows)
            })
        });
        let groups: Vec<Div> = groups.collect();
        let nothing = groups.is_empty().then(|| {
            div()
                .p(px(S2))
                .small()
                .text_color(rgb(palette.muted))
                .child("No connection matches.")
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
                    .children(groups)
                    .children(nothing),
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

    fn row(
        &self,
        saved: &SavedConnection,
        open: bool,
        now: u64,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = saved.id;
        let picked = self.selected == Some(id);
        let place = match &saved.server_version {
            Some(version) => format!("{} · {} {version}", saved.host, saved.engine.short_name()),
            None => saved.host.to_string(),
        };
        let state: AnyElement = if open {
            div()
                .flex()
                .items_center()
                .gap(px(S1))
                .small()
                .medium()
                .text_color(rgb(palette.ok))
                .child(dot(palette.ok, 7.))
                .child("open")
                .into_any_element()
        } else {
            div()
                .small()
                .text_color(rgb(palette.muted))
                .children(
                    saved
                        .last_used_at
                        .and_then(|at| u64::try_from(at).ok())
                        .map(|at| units::ago(now, at)),
                )
                .into_any_element()
        };
        div()
            .id(("saved", u64::try_from(id).unwrap_or_default()))
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(10.))
            .py(px(7.))
            .rounded(px(RADIUS))
            .cursor_pointer()
            .when(picked, |d| d.bg(rgb(palette.chip)))
            .when(!picked, |d| d.hover(|s| s.bg(rgb(palette.hover_side))))
            .on_click(cx.listener(move |launcher, event: &ClickEvent, _, cx| {
                launcher.select(id, cx);
                // A double click opens it, as in Finder.
                if event.click_count() == 2 {
                    launcher.open_window(cx);
                }
            }))
            .child(
                div()
                    .size(px(10.))
                    .flex_none()
                    .rounded(px(2.))
                    .bg(rgb(palette.hue(saved.environment.hue))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .mono()
                            .semibold()
                            .when(picked, |d| d.text_color(rgb(palette.accent)))
                            .child(SharedString::from(saved.name.to_string())),
                    )
                    .child(
                        div()
                            .truncate()
                            .caption()
                            .text_color(rgb(palette.muted))
                            .child(place),
                    ),
            )
            .child(state)
            .into_any_element()
    }

    /// The selected connection: what it is, how it is kept safe, and what
    /// was last done on it.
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
                    .child("Pick a connection on the left."),
            );
        };
        let database = self.database_card(saved, palette, cx);
        let head = Self::detail_head(saved, palette, cx);
        let (connection, safety) = Self::detail_cards(saved, palette);
        body.child(
            div()
                .w_full()
                .max_w(px(DETAIL_MAX))
                .px(px(28.))
                .py(px(S6))
                .flex()
                .flex_col()
                .gap(px(18.))
                .child(database)
                .child(head)
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(18.))
                        .child(connection)
                        .child(safety),
                )
                .child(self.pick_up(palette, cx)),
        )
    }

    /// The selected connection's database: each of its environments, one
    /// pressed to show it below, and what they share.
    fn database_card(&self, saved: &SavedConnection, palette: &Palette, cx: &Context<Self>) -> Div {
        let all = self.saved.as_deref().unwrap_or_default();
        let mut members: Vec<&SavedConnection> = all
            .iter()
            .filter(|s| s.group.id == saved.group.id)
            .collect();
        members.sort_by_key(|s| (s.replica, self.pipeline_position(s.environment.id)));
        let count = members.iter().filter(|s| !s.replica).count();
        let about = match (count, members.len() - count) {
            (1, 0) => "One environment so far. Add staging or production as another environment of it, and they share what is learned here.".to_owned(),
            (n, 0) => format!("{n} environments, sharing knowledge, saved SQL and history."),
            (n, r) => format!(
                "{n} environment{} and {r} replica{}, sharing knowledge, saved SQL and history.",
                if n == 1 { "" } else { "s" },
                if r == 1 { "" } else { "s" }
            ),
        };
        let pills = members.into_iter().map(|member| {
            let id = member.id;
            let on = member.id == saved.id;
            let color = palette.hue(member.environment.hue);
            div()
                .id(("member", u64::try_from(id).unwrap_or_default()))
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(S2))
                .h(px(26.))
                .rounded(px(RADIUS))
                .border_1()
                .border_color(rgb(if on { color } else { palette.border }))
                .when(on, |d| d.bg(rgb(palette.work)))
                .cursor_pointer()
                .small()
                .child(dot(color, 7.))
                .child(div().semibold().child(member.environment.name.to_string()))
                .when(member.replica, |d| {
                    d.child(div().text_color(rgb(palette.muted)).child("replica"))
                })
                .when(*member.name != *member.environment.name, |d| {
                    d.child(
                        div()
                            .mono()
                            .text_color(rgb(palette.muted))
                            .child(member.name.to_string()),
                    )
                })
                .on_click(cx.listener(move |launcher, _, _, cx| launcher.select(id, cx)))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(S2))
                    .child(
                        div()
                            .caption()
                            .text_color(rgb(palette.muted))
                            .child("DATABASE"),
                    )
                    .child(div().headline().child(saved.group.name.to_string())),
            )
            .child(div().flex().flex_wrap().gap(px(S2)).children(pills))
            .child(div().small().text_color(rgb(palette.muted)).child(about))
    }

    /// The connection's colour, name and what it runs, and its actions.
    fn detail_head(saved: &SavedConnection, palette: &Palette, cx: &Context<Self>) -> Div {
        let id = saved.id;
        let color = palette.hue(saved.environment.hue);
        let about = match &saved.server_version {
            Some(version) => format!(
                "{} · {} {version}",
                saved.environment.name,
                saved.engine.display_name()
            ),
            None => format!(
                "{} · {}",
                saved.environment.name,
                saved.engine.display_name()
            ),
        };
        div()
            .flex()
            .items_center()
            .gap(px(14.))
            .child(div().w(px(8.)).h(px(44.)).rounded(px(3.)).bg(rgb(color)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .mono()
                            .headline()
                            .child(SharedString::from(saved.name.to_string())),
                    )
                    .child(div().text_color(rgb(palette.muted)).child(about)),
            )
            .child(
                Button::new("edit", "Edit")
                    .render(palette)
                    .on_click(cx.listener(move |launcher, _, window, cx| {
                        launcher.show(Ask::Edit(id), window, cx);
                    })),
            )
            .child(
                Button::new("duplicate", "Duplicate")
                    .render(palette)
                    .on_click(cx.listener(move |launcher, _, window, cx| {
                        let original = launcher.selected_connection().cloned();
                        launcher.open_form(original, true, window, cx, |_, _| {});
                    })),
            )
            .child(
                Button::new("open-window", "Open window")
                    .kind(Kind::Primary)
                    .render(palette)
                    .on_click(cx.listener(|launcher, _, _, cx| launcher.open_window(cx))),
            )
    }

    /// The Connection and Safety cards.
    fn detail_cards(saved: &SavedConnection, palette: &Palette) -> (Div, Div) {
        let color = palette.hue(saved.environment.hue);
        let route = saved.route.as_ref().map_or_else(
            || "Direct".to_owned(),
            |route| format!("SSH {}@{}:{}", route.user, route.host, route.port),
        );
        let connection = card(palette)
            .flex_1()
            .min_w_0()
            .child(div().semibold().child("Connection"))
            .child(fact(
                palette,
                "Host",
                format!("{}:{}", saved.host, saved.port),
                true,
            ))
            .child(fact(palette, "Database", saved.database.to_string(), true))
            .child(fact(palette, "User", saved.user.to_string(), true))
            .child(fact(palette, "Password", "macOS Keychain".into(), false))
            .child(fact(palette, "TLS", saved.tls.display_name().into(), false))
            .child(fact(palette, "Route", route, false));
        let assistant = match saved.ai_access {
            AiAccess::SuggestOnly => "Suggests SQL; runs nothing",
            AiAccess::Read => "May run reads, in a read-only session",
            AiAccess::DraftWrites => "Drafts writes; each waits for your approval",
        };
        let safety = card(palette)
            .flex_1()
            .min_w_0()
            .child(div().semibold().child("Safety"))
            .child(
                div()
                    .flex()
                    .gap(px(S3))
                    .child(fact_name(palette, "Colour"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(S2))
                            .child(div().size(px(10.)).rounded(px(2.)).bg(rgb(color)))
                            .child(format!(
                                "{}: the window’s title bar",
                                saved.environment.name
                            )),
                    ),
            )
            .child(fact(palette, "Assistant", assistant.into(), false));
        (connection, safety)
    }

    /// "Pick up where you left off": the latest statements on it.
    fn pick_up(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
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
                    .child(
                        div()
                            .flex_1()
                            .semibold()
                            .child("Pick up where you left off"),
                    )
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

fn fact_name(palette: &Palette, name: &'static str) -> Div {
    div()
        .w(px(140.))
        .flex_none()
        .text_color(rgb(palette.muted))
        .child(name)
}

/// One fact in a card: its name, then its value (typed values in mono).
fn fact(palette: &Palette, name: &'static str, value: String, typed: bool) -> Div {
    div()
        .flex()
        .gap(px(S3))
        .child(fact_name(palette, name))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .when(typed, crate::theme::ty::Type::mono)
                .child(value),
        )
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
