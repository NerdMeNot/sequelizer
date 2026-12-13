//! Home: the page of a window that holds no connection. Every saved
//! database with its environments, one connection's details and where you
//! left off, and the ways in for a first run. New, Edit and Test open
//! here; a connection opens in a window of its own.

use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Entity, FocusHandle, Focusable, IntoElement,
    ParentElement, Render, SharedString, Styled, Subscription, Window, WindowControlArea, div,
    prelude::*, px, rgb,
};
use sequelizer_engine::{AiAccess, SshKey, TlsMode};
use sequelizer_store::{Environment, Group, HistoryEntry, PasswordFrom, SavedConnection, Scope};

use crate::arrive::{Arrive, ArriveEvent};
use crate::assets::Icon;
use crate::connections::{ConnectionForm, FormEvent, note_text};
use crate::db;
use crate::field::{FieldEvent, TextField};
use crate::io::Io;
use crate::local::Local;
use crate::theme::size::{RADIUS, RADIUS_LARGE, S1, S2, S3, S4, S6, TITLE_BAR};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind, caption, dot};
use crate::units;
use crate::windows::{self, Opening};

/// What the window is asked to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// The list, as it was.
    List,
    /// A new connection; with a URL, typed into the URL tab.
    New(Option<Box<str>>),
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
/// Rename, pressed: the database and the field for its new name.
struct Renaming {
    group: i64,
    field: Entity<TextField>,
    _events: Subscription,
}

struct FormScreen {
    view: Entity<ConnectionForm>,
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
    selected: Option<i64>,
    /// The selected connection's latest statements, for Pick up.
    recent: Vec<HistoryEntry>,
    /// The More options sheet, over Home.
    form: Option<FormScreen>,
    /// Asked for before the list arrived.
    pending: Option<Ask>,
    /// The saved connections that have a window open.
    open: Vec<i64>,
    /// The one box: R1 on the first run, the strip over the databases
    /// after (R8).
    arrive: Entity<Arrive>,
    /// Each saved connection's tables, from its cached catalog.
    tables: Vec<(i64, u64)>,
    /// CA certificates and client certificates kept.
    certificates: (u64, u64),
    /// The connection whose Forget is being asked about.
    forgetting: Option<i64>,
    /// The database being renamed, and its field.
    renaming: Option<Renaming>,
    _arrive_events: Subscription,
}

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
        let arrive = cx.new(|cx| Arrive::new(appearance, Vec::new(), cx));
        let arrive_events = cx.subscribe_in(&arrive, window, |launcher, _, event, window, cx| {
            match event {
                ArriveEvent::More(text) => {
                    // The form keeps its own copy of what was typed.
                    let text = (!text.is_empty()).then(|| text.clone());
                    launcher.show(Ask::New(text), window, cx);
                }
                ArriveEvent::Opened { saved, connection } => {
                    // Its own window gets the open connection: a handle on
                    // the connection's task and a copy of the settings.
                    let opening = Opening::Open {
                        saved: SavedConnection::clone(saved),
                        connection: connection.clone(),
                        new: true,
                    };
                    cx.defer(move |cx| {
                        windows::open_work(opening, cx);
                    });
                    Self::reload(Some(saved.id), window, cx);
                }
            }
        });
        let launcher = Self {
            appearance,
            focus: cx.focus_handle(),
            saved: None,
            environments: Vec::new(),
            groups: Vec::new(),
            selected: None,
            recent: Vec::new(),
            form: None,
            pending: None,
            open: Vec::new(),
            arrive,
            tables: Vec::new(),
            certificates: (0, 0),
            forgetting: None,
            renaming: None,
            _arrive_events: arrive_events,
        };
        Self::reload(None, window, cx);
        launcher
    }

    /// Reads the saved list again, then selects `select` (or keeps the
    /// selection) and shows what was asked meanwhile.
    fn reload(select: Option<i64>, window: &Window, cx: &Context<Self>) {
        let loading = cx.global::<Local>().ask(|store| {
            let saved = store.connections()?;
            // Counted from what is cached; a count that can't be read is
            // left out.
            let tables = saved
                .iter()
                .filter_map(|s| {
                    let scope = Scope {
                        connection: &s.name,
                        database: &s.database,
                    };
                    store.cached_tables(scope).ok().flatten().map(|n| (s.id, n))
                })
                .collect::<Vec<_>>();
            let certificates = store.kept_certificates().unwrap_or_default();
            Ok::<_, sequelizer_store::Error>((
                saved,
                store.environments()?,
                store.groups()?,
                tables,
                certificates,
            ))
        });
        cx.spawn_in(window, async move |launcher, cx| {
            let (saved, environments, groups, tables, certificates) = match loading.await {
                Some(Ok(read)) => read,
                // An unreadable file lists nothing; the store said why on stderr.
                _ => (Vec::new(), Vec::new(), Vec::new(), Vec::new(), (0, 0)),
            };
            launcher
                .update_in(cx, |launcher, window, cx| {
                    let keep = select.or(launcher.selected);
                    launcher.selected = keep
                        .filter(|id| saved.iter().any(|s| s.id == *id))
                        .or_else(|| saved.first().map(|s| s.id));
                    let first_run = saved.is_empty();
                    launcher.saved = Some(saved);
                    launcher.tables = tables;
                    launcher.certificates = certificates;
                    launcher
                        .arrive
                        .update(cx, |arrive, cx| arrive.set_another(!first_run, cx));
                    // The box keeps its own list, to guess from.
                    let for_box = environments.clone();
                    launcher
                        .arrive
                        .update(cx, |arrive, cx| arrive.set_environments(for_box, cx));
                    launcher.environments = environments;
                    launcher.groups = groups;
                    if first_run && launcher.form.is_none() {
                        let place = launcher.arrive.read(cx).focus_handle(cx);
                        window.focus(&place, cx);
                        // SEQUELIZER_DEV_ARRIVE=<text>[!]: typed in the
                        // box, and with `!` Connect pressed. For
                        // development, never in normal use.
                        if let Ok(text) = std::env::var("SEQUELIZER_DEV_ARRIVE") {
                            let (text, connect) = match text.strip_suffix('!') {
                                Some(text) => (text, true),
                                None => (text.as_str(), false),
                            };
                            launcher
                                .arrive
                                .update(cx, |arrive, cx| arrive.drive(text, connect, cx));
                        }
                    }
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
            FormEvent::Opened {
                saved,
                connection,
                new,
            } => {
                // Its own window gets the open connection: a handle on the
                // connection's task and the form's copy of the settings.
                let opening = Opening::Open {
                    saved: SavedConnection::clone(saved),
                    connection: connection.clone(),
                    new: *new,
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
        }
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

    fn toggle_appearance(&mut self, cx: &mut Context<Self>) {
        let appearance = self.appearance.toggled();
        self.set_look(appearance, cx);
        cx.emit(crate::frame::PageEvent::Looked(appearance));
    }

    /// Whether a form or a check is open, which closing would lose.
    pub const fn busy(&self) -> bool {
        self.form.is_some()
    }

    /// Light or dark, as drawn now.
    pub const fn appearance(&self) -> Appearance {
        self.appearance
    }

    /// The saved connections that have a window, marked in the list.
    /// Reads the saved list again, keeping the selection.
    pub fn reread(window: &Window, cx: &Context<Self>) {
        Self::reload(None, window, cx);
    }

    pub fn set_open(&mut self, open: Vec<i64>, cx: &mut Context<Self>) {
        self.open = open;
        cx.notify();
    }

    /// Light or dark, for the list, the form and the test.
    pub fn set_look(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        if let Some(renaming) = &self.renaming {
            renaming
                .field
                .update(cx, |field, cx| field.set_appearance(appearance, cx));
        }
        if let Some(form) = &self.form {
            form.view
                .update(cx, |form, cx| form.set_appearance(appearance, cx));
        }
        self.arrive
            .update(cx, |arrive, cx| arrive.set_look(appearance, cx));
        cx.notify();
    }
}

impl Render for Launcher {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        let body: AnyElement = match &self.saved {
            None => div().into_any_element(),
            Some(saved) if saved.is_empty() => self.first_database(palette).into_any_element(),
            Some(_) => div()
                .size_full()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex_none()
                        .px(px(28.))
                        .pt(px(18.))
                        .pb(px(S4))
                        .border_b_1()
                        .border_color(rgb(palette.border))
                        .bg(rgb(palette.work))
                        // Entity handles are cheap references.
                        .child(self.arrive.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .child(self.list(palette, cx))
                        .child(self.detail(palette, cx)),
                )
                .into_any_element(),
        };
        // The sheet over Home, Home dimmed behind it.
        let sheet = self.form.as_ref().map(|form| {
            div()
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .pt(px(28.))
                .pb(px(S3))
                .px(px(S3))
                .bg(gpui::rgba(SCRIM))
                .child(form.view.clone())
        });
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
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(body)
                    .children(sheet),
            )
    }
}

/// Over Home while the sheet is open: Home dimmed, still seen.
const SCRIM: u32 = 0x141e_2d47;

impl Launcher {
    /// The window's bar: where you are, the way back, and light or dark.
    fn title_bar(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let (look, look_label) = match self.appearance {
            Appearance::Light => (Icon::Moon, "Dark"),
            Appearance::Dark => (Icon::Sun, "Light"),
        };
        let left = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(div().semibold().child("Sequelizer"))
            .child(div().text_color(rgb(palette.muted)).child("· Home"));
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

    /// The list (R8): the databases, the most recently used first, each
    /// with its environments as pills pressed to open them; and how open
    /// windows are found.
    fn list(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let now = now();
        let saved = self.saved.as_deref().unwrap_or_default();
        let databases = saved.iter().fold(Vec::<&Group>::new(), |mut found, s| {
            if !found.iter().any(|g| g.id == s.group.id) {
                found.push(&s.group);
            }
            found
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
            .child(
                div()
                    .id("connection-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(S3))
                    .py(px(14.))
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(section("Databases · most recent first", palette))
                    .children(
                        databases
                            .into_iter()
                            .map(|group| self.database_row(group, now, palette, cx)),
                    ),
            )
            .child(
                div()
                    .px(px(22.))
                    .py(px(S3))
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child(
                        "Press a pill to open it in a window of its own; one already open comes to the front. Open windows are in the Window menu, ⌘` cycles them.",
                    ),
            )
    }

    /// A database: its name, how many tables and environments, and its
    /// environments as pills, each pressed to open it. The row pressed
    /// shows the database beside the list.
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
        let about = [self.tables_of(&members).map(|n| plural(n, "table")), last]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
        // The environment last used is the one shown when the row is pressed.
        let first = members.iter().max_by_key(|s| s.last_used_at).map(|s| s.id);
        let pills = members.iter().map(|member| {
            let id = member.id;
            let open = self.open.contains(&id);
            env_pill(member, open, palette)
                .id(("pill", u64::try_from(id).unwrap_or_default()))
                .cursor_pointer()
                .hover(|s| s.border_color(rgb(palette.strong)))
                .tooltip(crate::ui::tip(
                    if open {
                        "Show its window"
                    } else {
                        "Open it in a window"
                    },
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
                            .min_w_0()
                            .truncate()
                            .mono()
                            .semibold()
                            .when(picked, |d| d.text_color(rgb(palette.accent)))
                            .child(SharedString::from(group.name.to_string())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .caption()
                            .text_color(rgb(palette.muted))
                            .child(about),
                    ),
            )
            .child(div().flex().flex_wrap().gap(px(S1)).children(pills))
            .into_any_element()
    }

    /// The most tables any of `members`' cached catalogs holds.
    fn tables_of(&self, members: &[&SavedConnection]) -> Option<u64> {
        members
            .iter()
            .filter_map(|m| {
                self.tables
                    .iter()
                    .find(|(id, _)| *id == m.id)
                    .map(|(_, n)| *n)
            })
            .max()
    }

    /// The selected database (R8): its name and what it holds, its
    /// environments in a grid, what was last run on the one picked, and
    /// what Sequelizer keeps.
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
        body.child(
            div()
                .w_full()
                .max_w(px(DETAIL_MAX))
                .px(px(28.))
                .py(px(22.))
                .flex()
                .flex_col()
                .gap(px(S4))
                .child(self.database_head(saved, &members, palette, cx))
                .child(self.environment_grid(saved, &members, palette, cx))
                .child(
                    div()
                        .flex()
                        .gap(px(14.))
                        .child(self.last_run(saved, palette, cx))
                        .child(self.kept_card(palette)),
                ),
        )
    }

    /// The database's name (or the field renaming it), what it holds, and
    /// Rename and Add an environment.
    fn database_head(
        &self,
        saved: &SavedConnection,
        members: &[&SavedConnection],
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let environments = members.iter().filter(|s| !s.replica).count();
        let replicas = members.len() - environments;
        let mut about: Vec<String> = Vec::new();
        about.extend(self.tables_of(members).map(|n| plural(n, "table")));
        about.push(match replicas {
            0 => plural(count(environments), "environment"),
            1 => format!(
                "{} and a replica",
                plural(count(environments), "environment")
            ),
            r => format!(
                "{} and {}",
                plural(count(environments), "environment"),
                plural(count(r), "replica")
            ),
        });
        let group = saved.group.id;
        let name: AnyElement = match &self.renaming {
            Some(renaming) if renaming.group == group => div()
                .w(px(320.))
                // Entity handles are cheap references.
                .child(renaming.field.clone())
                .into_any_element(),
            _ => div()
                .mono()
                .headline()
                .child(SharedString::from(saved.group.name.to_string()))
                .into_any_element(),
        };
        let renaming = self.renaming.as_ref().is_some_and(|r| r.group == group);
        div()
            .flex()
            .items_end()
            .gap(px(10.))
            .child(
                div().flex().flex_col().gap(px(3.)).child(name).child(
                    div()
                        .text_color(rgb(palette.muted))
                        .child(about.join(" · ")),
                ),
            )
            .child(div().flex_1())
            .when(renaming, |d| {
                d.child(
                    Button::new("rename-cancel", "Cancel")
                        .kind(Kind::Quiet)
                        .render(palette)
                        .on_click(cx.listener(|launcher, _, _, cx| {
                            launcher.renaming = None;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("rename-save", "Save name")
                        .kind(Kind::Primary)
                        .render(palette)
                        .on_click(cx.listener(|launcher, _, window, cx| {
                            launcher.rename_done(window, cx);
                        })),
                )
            })
            .when(!renaming, |d| {
                d.child(
                    Button::new("rename", "Rename")
                        .render(palette)
                        .on_click(cx.listener(move |launcher, _, window, cx| {
                            launcher.start_rename(group, window, cx);
                        })),
                )
                .child(
                    Button::new("add-environment", "Add an environment")
                        .icon(Icon::Plus)
                        .render(palette)
                        .on_click(cx.listener(move |launcher, _, window, cx| {
                            launcher.open_form(None, false, window, cx, move |form, cx| {
                                form.join(group, cx);
                            });
                        })),
                )
            })
    }

    /// The database's environments, one row each: its pill, the login and
    /// where it is, the server, TLS, what the assistant may do, and Open
    /// (or Show), Edit, Duplicate and Forget.
    fn environment_grid(
        &self,
        picked: &SavedConnection,
        members: &[&SavedConnection],
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let head = grid_row([
            "Environment".into_any_element(),
            "Connection".into_any_element(),
            "Server".into_any_element(),
            "TLS".into_any_element(),
            "AI may".into_any_element(),
            div().into_any_element(),
        ])
        .caption()
        .semibold()
        .text_color(rgb(palette.muted))
        .bg(rgb(palette.input));
        let rows = members
            .iter()
            .map(|member| self.environment_row(member, member.id == picked.id, palette, cx));
        div()
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.work))
            .overflow_hidden()
            .child(head)
            .children(rows)
    }

    /// One environment in the grid. Pressed, it is the one picked for
    /// Last run.
    fn environment_row(
        &self,
        saved: &SavedConnection,
        picked: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = saved.id;
        let key = u64::try_from(id).unwrap_or_default();
        let open = self.open.contains(&id);
        let environment = div()
            .flex()
            .flex_col()
            .items_start()
            .gap(px(S1))
            .child(env_pill(saved, open, palette))
            .when(open, |d| {
                d.child(
                    div()
                        .caption()
                        .text_color(rgb(palette.ok))
                        .child("● Its window is open"),
                )
            });
        let place = match &saved.route {
            Some(route) => format!(
                "{}:{}/{} · via {}",
                saved.host, saved.port, saved.database, route.host
            ),
            None => format!("{}:{}/{}", saved.host, saved.port, saved.database),
        };
        let connection = div()
            .flex()
            .flex_col()
            .min_w_0()
            .child(
                div()
                    .mono()
                    .semibold()
                    .small()
                    .child(SharedString::from(saved.user.to_string())),
            )
            .child(
                div()
                    .mono()
                    .caption()
                    .truncate()
                    .text_color(rgb(palette.muted))
                    .child(place),
            );
        let server = saved
            .server_version
            .as_ref()
            .map_or_else(|| "not opened yet".to_owned(), ToString::to_string);
        let tls = match saved.tls {
            TlsMode::Off => "off",
            TlsMode::Require => "require",
            TlsMode::Verify => "verify full",
        };
        let ai = match saved.ai_access {
            AiAccess::SuggestOnly => "suggest only",
            AiAccess::Read => "read",
            AiAccess::DraftWrites => "draft writes",
        };
        let muted = |text: String| {
            div()
                .small()
                .text_color(rgb(palette.muted))
                .child(text)
                .into_any_element()
        };
        let actions = if self.forgetting == Some(id) {
            Self::forget_confirm(saved, palette, cx)
        } else {
            self.row_actions(saved, open, picked, palette, cx)
        };
        grid_row([
            environment.into_any_element(),
            connection.into_any_element(),
            muted(server),
            muted(tls.to_owned()),
            muted(ai.to_owned()),
            actions,
        ])
        .id(("environment", key))
        .border_t_1()
        .border_color(rgb(palette.line))
        .when(picked, |d| d.bg(rgb(palette.chip)))
        .cursor_pointer()
        .on_click(cx.listener(move |launcher, event: &ClickEvent, _, cx| {
            launcher.select(id, cx);
            if event.click_count() == 2 {
                launcher.open_id(id, cx);
            }
        }))
        .into_any_element()
    }

    /// Open (or Show), Edit, Duplicate and Forget.
    fn row_actions(
        &self,
        saved: &SavedConnection,
        open: bool,
        picked: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = saved.id;
        let key = u64::try_from(id).unwrap_or_default();
        let (go, go_label) = if open {
            ("show", "Show")
        } else {
            ("open", "Open")
        };
        div()
            .flex()
            .justify_end()
            .gap(px(S1))
            .child(
                Button::new((go, key), go_label)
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
            .child(
                Button::new(("edit", key), "Edit")
                    .kind(Kind::Quiet)
                    .small()
                    .render(palette)
                    .on_click(cx.listener(move |launcher, _, window, cx| {
                        cx.stop_propagation();
                        launcher.show(Ask::Edit(id), window, cx);
                    })),
            )
            .child(
                Button::new(("duplicate", key), "Duplicate")
                    .kind(Kind::Quiet)
                    .small()
                    .render(palette)
                    .on_click(cx.listener(move |launcher, _, window, cx| {
                        cx.stop_propagation();
                        // The sheet edits its own copy until it is saved.
                        let original = launcher
                            .saved
                            .as_deref()
                            .and_then(|all| all.iter().find(|s| s.id == id))
                            .cloned();
                        launcher.open_form(original, true, window, cx, |_, _| {});
                    })),
            )
            .child(
                // A connection whose window is open is closed first.
                Button::new(("forget", key), "Forget")
                    .kind(Kind::Quiet)
                    .small()
                    .disabled(open)
                    .render(palette)
                    .when(!open, |d| {
                        d.text_color(rgb(palette.danger)).on_click(cx.listener(
                            move |launcher, _, _, cx| {
                                cx.stop_propagation();
                                launcher.forgetting = Some(id);
                                cx.notify();
                            },
                        ))
                    })
                    .when(open, |d| {
                        d.tooltip(crate::ui::tip(
                            "Close its window first",
                            None,
                            self.appearance,
                        ))
                    }),
            )
            .into_any_element()
    }

    /// Forget, asked in place: what goes with it, Forget and Keep.
    fn forget_confirm(
        saved: &SavedConnection,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = saved.id;
        div()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(S1))
            .child(
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child(format!(
                        "Forget {}, its password and files?",
                        saved.environment.name
                    )),
            )
            .child(
                Button::new("forget-keep", "Keep")
                    .kind(Kind::Quiet)
                    .small()
                    .render(palette)
                    .on_click(cx.listener(|launcher, _, _, cx| {
                        cx.stop_propagation();
                        launcher.forgetting = None;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("forget-yes", "Forget")
                    .small()
                    .render(palette)
                    .text_color(rgb(palette.danger))
                    .on_click(cx.listener(move |launcher, _, window, cx| {
                        cx.stop_propagation();
                        launcher.forget(id, window, cx);
                    })),
            )
            .into_any_element()
    }

    /// What was last run on the environment picked, pressed to open it
    /// there in a new tab, unrun.
    fn last_run(
        &self,
        saved: &SavedConnection,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let card = div()
            .id("last-run")
            .flex_1()
            .min_w_0()
            .p(px(S3))
            .flex()
            .flex_col()
            .gap(px(7.))
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.work))
            .child(caption(
                &format!("Last run on {}", saved.environment.name),
                palette,
            ));
        let Some(entry) = self.recent.first() else {
            return card.child(note_text(
                palette,
                "Nothing yet: statements run here show, to pick up where you left off.",
            ));
        };
        let when = u64::try_from(entry.ran_at).map_or_default(|at| units::ago(now(), at));
        let rows = entry.rows.map(|n| plural(n, "row"));
        let said = [Some(when), rows, Some(format!("{} ms", entry.duration_ms))]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
        card.cursor_pointer()
            .hover(|s| s.border_color(rgb(palette.strong)))
            .on_click(cx.listener(|launcher, _, _, cx| launcher.pick_up_at(0, cx)))
            .child(
                div()
                    .mono()
                    .small()
                    .line_clamp(2)
                    // Shown text is owned by the element.
                    .child(SharedString::from(entry.sql.trim().to_owned())),
            )
            .child(div().caption().text_color(rgb(palette.muted)).child(said))
    }

    /// What Sequelizer keeps: passwords, certificates and keys, only those
    /// the person typed or chose.
    fn kept_card(&self, palette: &Palette) -> impl IntoElement {
        let saved = self.saved.as_deref().unwrap_or_default();
        let passwords = saved
            .iter()
            .filter(|s| s.password == PasswordFrom::System)
            .count();
        let keys = saved
            .iter()
            .filter(|s| {
                s.route
                    .as_ref()
                    .is_some_and(|r| matches!(r.key, SshKey::Kept(_)))
            })
            .count();
        let (ca, client) = self.certificates;
        let counted = [
            Some(plural(count(passwords), "password")),
            (ca > 0).then(|| plural(ca, "CA certificate")),
            (client > 0).then(|| plural(client, "client certificate")),
            (keys > 0).then(|| plural(count(keys), "SSH key")),
        ]
        .into_iter()
        .flatten()
        .chain(["only what you typed or chose".to_owned()])
        .collect::<Vec<_>>()
        .join(" · ");
        div()
            .flex_1()
            .min_w_0()
            .p(px(S3))
            .flex()
            .flex_col()
            .gap(px(7.))
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.work))
            .child(caption("Kept by Sequelizer", palette))
            .child(div().small().child(counted))
            .child(
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child(concat!(
                        "Certificates in its own file; passwords and keys in ",
                        crate::secrets::store_name!(),
                        ", beside it."
                    )),
            )
    }

    /// Rename, pressed: the name becomes a field.
    fn start_rename(&mut self, group: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self
            .saved
            .as_deref()
            .and_then(|all| all.iter().find(|s| s.group.id == group))
            .map(|s| s.group.name.to_string())
        else {
            return;
        };
        let appearance = self.appearance;
        let field = cx.new(|cx| {
            let mut field = TextField::new(&name, cx).mono();
            field.set_appearance(appearance, cx);
            field
        });
        let events = cx.subscribe_in(&field, window, |launcher, _, event, window, cx| {
            if let FieldEvent::Submit = event {
                launcher.rename_done(window, cx);
            }
        });
        let place = field.read(cx).focus_handle(cx);
        window.focus(&place, cx);
        self.renaming = Some(Renaming {
            group,
            field,
            _events: events,
        });
        cx.notify();
    }

    /// The new name, kept; a blank one changes nothing.
    fn rename_done(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(renaming) = self.renaming.take() else {
            return;
        };
        let (group, name): (i64, Box<str>) =
            (renaming.group, renaming.field.read(cx).text().trim().into());
        let renamed = cx
            .global::<Local>()
            .ask(move |store| store.rename_group(group, &name));
        let select = self.selected;
        cx.spawn_in(window, async move |launcher, cx| {
            // A name that wasn't kept stays as it was; the list says so.
            renamed.await;
            launcher
                .update_in(cx, |_, window, cx| Self::reload(select, window, cx))
                .ok();
        })
        .detach();
        cx.notify();
    }

    /// Forgets saved connection `id`: its settings, files and secrets.
    fn forget(&mut self, id: i64, window: &Window, cx: &mut Context<Self>) {
        self.forgetting = None;
        let forgetting = db::forget_password(cx.global::<Io>(), id);
        let removing = cx
            .global::<Local>()
            .ask(move |store| store.forget_connection(id));
        cx.spawn_in(window, async move |launcher, cx| {
            // The secrets go first; a store that kept the connection
            // still lists it, to try again.
            forgetting.await.ok();
            removing.await;
            launcher
                .update_in(cx, |_, window, cx| Self::reload(None, window, cx))
                .ok();
        })
        .detach();
        cx.notify();
    }

    /// No saved connection yet (R1): the one box, nothing looked for.
    fn first_database(&self, palette: &Palette) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .justify_center()
            .pt(px(160.))
            .child(
                div()
                    .w(px(720.))
                    .flex()
                    .flex_col()
                    .gap(px(S4))
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(px(S2))
                            .child(div().headline().child("Connect to a database"))
                            .child(
                                div()
                                    .text_color(rgb(palette.muted))
                                    .child("PostgreSQL 14 or newer."),
                            ),
                    )
                    // Entity handles are cheap references.
                    .child(self.arrive.clone())
                    .child(div().pt(px(S6)).small().text_color(rgb(palette.muted)).child(concat!(
                        "Nothing is looked for on this Mac: you type it, Sequelizer keeps it. · ",
                        "Passwords stay in ",
                        crate::secrets::store_name!(),
                        "."
                    ))),
            )
    }
}

/// Seconds since 1970, for "2 h ago".
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// A heading over a part of the list.
fn section(title: &'static str, palette: &Palette) -> Div {
    div()
        .px(px(10.))
        .pt(px(S2))
        .pb(px(2.))
        .child(caption(title, palette))
}

/// An environment as a pill: its colour, its name, and "replica".
/// Ringed when its window is open.
fn env_pill(saved: &SavedConnection, open: bool, palette: &Palette) -> Div {
    let color = palette.hue(saved.environment.hue);
    div()
        .flex()
        .items_center()
        .gap(px(5.))
        .px(px(7.))
        .h(px(20.))
        .rounded(px(10.))
        .border_1()
        .border_color(rgb(if open { palette.ok } else { palette.border }))
        .bg(rgb(palette.work))
        .caption()
        .child(dot(color, 6.))
        .child(SharedString::from(saved.environment.name.to_string()))
        .when(saved.replica, |d| {
            d.child(div().text_color(rgb(palette.muted)).child("replica"))
        })
}

/// How many, for `plural`.
fn count(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// "1 table", "64 tables".
fn plural(n: u64, one: &str) -> String {
    match n {
        1 => format!("1 {one}"),
        n => format!("{n} {one}s"),
    }
}

/// A row of the environment grid, its columns at the board's widths.
fn grid_row(cells: [AnyElement; 6]) -> Div {
    const WIDTHS: [Option<f32>; 6] = [
        Some(150.),
        None,
        Some(110.),
        Some(90.),
        Some(100.),
        Some(270.),
    ];
    div()
        .flex()
        .items_center()
        .gap(px(S3))
        .px(px(14.))
        .py(px(10.))
        .children(cells.into_iter().zip(WIDTHS).map(|(cell, width)| {
            let column = div().min_w_0().child(cell);
            match width {
                Some(width) => column.w(px(width)).flex_none(),
                None => column.flex_1(),
            }
        }))
}

#[cfg(test)]
mod tests {
    use super::{count, plural};

    #[test]
    fn counts_are_said_as_people_say_them() {
        assert_eq!(plural(1, "table"), "1 table");
        assert_eq!(plural(0, "replica"), "0 replicas");
        assert_eq!(plural(count(64), "table"), "64 tables");
    }
}
