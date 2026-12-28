//! Connections: the page of a window that holds no connection, from the
//! Connections boards. On a first run it is the form alone; after, the
//! saved databases are listed beside it, each with its environments as
//! pills. One pressed shows that connection (`saved.rs`): where it goes,
//! its password asked when it isn't kept, Connect, Edit, Duplicate and
//! Forget. New connection shows the form (`form.rs`). A connection opens
//! in a window of its own.

use gpui::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Div, Entity, FocusHandle, Focusable,
    IntoElement, ParentElement as _, Render, SharedString, Styled as _, Subscription, Window,
    WindowControlArea, div, prelude::*, px, rgb, svg,
};
use sequelizer_engine::Engine;
use sequelizer_store::{Environment, Group, SavedConnection, Scope};

use crate::assets::Icon;
use crate::field::{FieldEvent, TextField};
use crate::frame::PageEvent;
use crate::local::Local;
use crate::theme::size::{HAIR, RADIUS, RADIUS_LARGE, S1, S2, S3, S4, TITLE_BAR};
use crate::theme::ty::Type;
use crate::theme::{self, Palette};
use crate::ui::{icon, icon_button, mark, tip};
use crate::windows::{self, Opening, Then};

mod cloud;
mod cluster;
mod file;
mod files;
mod form;
mod form_view;
mod guess;
mod jump;
mod lake;
mod named;
mod save_as;
mod saved;
mod steps;
mod store;
mod through;
mod token;
mod trouble;

pub use form_view::bind_keys;

pub use guess::plainly;

use form::{Database, Form, FormEvent, Menu, Tab};

/// What the window is asked to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// The page, as it was.
    List,
    /// A new connection; with a URL, typed into the URL tab.
    New(Option<Box<str>>),
    Edit(i64),
    /// Select it, connect to it, and show this in its window.
    Open(i64, Then),
}

/// The list's width beside the form.
const LIST: f32 = 300.;

struct FormScreen {
    view: Entity<Form>,
    _events: Subscription,
}

pub struct Connections {
    focus: FocusHandle,
    /// Saved connections, most recently used first; `None` until read.
    saved: Option<Vec<SavedConnection>>,
    /// The person's environments, in pipeline order, read with `saved`.
    environments: Vec<Environment>,
    /// The databases, by name, read with `saved`.
    groups: Vec<Group>,
    /// Each saved connection's tables, from its cached catalog.
    tables: Vec<(i64, u64)>,
    /// The saved connections that have a window open.
    open: Vec<i64>,
    /// The saved connection shown when no form is.
    selected: Option<i64>,
    /// New, Edit or Duplicate, in place of the saved one shown.
    form: Option<FormScreen>,
    /// Asked for before the list arrived.
    pending: Option<Ask>,
    /// It is over the window's connection, whose bar has the way back.
    over: bool,
    /// The saved connection that window holds.
    holds: Option<i64>,
    /// The form was asked for from there, and goes back there once done.
    returns: bool,
    /// The shown connection's card: its password, and how connecting went.
    card: saved::Card,
    _password_events: Subscription,
}

impl Focusable for Connections {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.form {
            Some(form) => form.view.read(cx).focus_handle(cx),
            None => self
                .card
                .asked_password(cx)
                .unwrap_or_else(|| self.focus.clone()),
        }
    }
}

impl std::fmt::Debug for Connections {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connections")
            .field("selected", &self.selected)
            .finish_non_exhaustive()
    }
}

impl Connections {
    pub fn new(window: &Window, cx: &mut Context<Self>) -> Self {
        let password = cx.new(|cx| TextField::new("", cx).secret());
        let password_events = cx.subscribe_in(
            &password,
            window,
            |page, _, event: &FieldEvent, window, cx| match event {
                FieldEvent::Changed => page.card.typed(cx),
                FieldEvent::Submit => page.connect_shown(window, cx),
            },
        );
        let page = Self {
            focus: cx.focus_handle(),
            saved: None,
            environments: Vec::new(),
            groups: Vec::new(),
            tables: Vec::new(),
            open: Vec::new(),
            selected: None,
            form: None,
            pending: None,
            over: false,
            holds: None,
            returns: false,
            card: saved::Card::new(password),
            _password_events: password_events,
        };
        Self::reload(None, window, cx);
        page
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
            Ok::<_, sequelizer_store::Error>((
                saved,
                store.environments()?,
                store.groups()?,
                tables,
            ))
        });
        cx.spawn_in(window, async move |page, cx| {
            let (saved, environments, groups, tables) = match loading.await {
                Some(Ok(read)) => read,
                // Said on the page, and not taken for a first run.
                other => {
                    if let Some(Err(error)) = other {
                        cx.update(|_, cx| crate::local::unreadable(&error.to_string(), cx))
                            // The window closed meanwhile.
                            .ok();
                    }
                    return;
                }
            };
            page.update_in(cx, |page, window, cx| {
                let keep = select.or(page.selected);
                let selected = keep
                    .filter(|id| saved.iter().any(|s| s.id == *id))
                    .or_else(|| saved.first().map(|s| s.id));
                if selected != page.selected {
                    page.select(selected, cx);
                }
                let first_run = saved.is_empty();
                let was_read = page.saved.is_some();
                page.saved = Some(saved);
                page.tables = tables;
                page.environments = environments;
                page.groups = groups;
                // The selection may have been made before the list was in.
                page.load_recent(cx);
                if first_run && page.form.is_none() {
                    // Nothing saved: the form is the page.
                    page.open_form(None, false, window, cx, |form, cx| {
                        // SEQUELIZER_DEV_ARRIVE=<text>[!]: typed into the
                        // URL, and with `!` Connect pressed. For
                        // development, never in normal use.
                        if let Ok(text) = crate::switches::var("SEQUELIZER_DEV_ARRIVE") {
                            let (text, connect) = match text.strip_suffix('!') {
                                Some(text) => (text, true),
                                None => (text.as_str(), false),
                            };
                            form.drive(text, connect, cx);
                        }
                    });
                }
                if !was_read && !first_run && page.form.is_none() {
                    window.focus(&page.focus, cx);
                }
                if let Some(ask) = page.pending.take() {
                    page.show(ask, window, cx);
                }
                // SEQUELIZER_DEV_CONNECT=add[:<host>]: Add environment
                // pressed on the database shown, and that host typed. For
                // screenshots, never in normal use.
                let spec = crate::switches::var("SEQUELIZER_DEV_CONNECT").unwrap_or_default();
                if let Some(rest) = spec.strip_prefix("add").filter(|_| !was_read)
                    && page.form.is_none()
                {
                    page.add_environment(window, cx);
                    // `add,environment`: New… pressed there too.
                    if let (",environment", Some(form)) = (rest, &page.form) {
                        form.view.update(cx, |form, cx| {
                            form.toggle_menu(Menu::Environment, window, cx);
                        });
                    }
                    if let (Some(host), Some(form)) = (rest.strip_prefix(':'), &page.form) {
                        form.view.update(cx, |form, cx| form.drive_host(host, cx));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Whether it is over a workspace, as it is drawn next.
    pub const fn set_over(&mut self, over: bool, holds: Option<i64>) {
        self.over = over;
        self.holds = holds;
    }

    /// Asked for from the window's workspace: `here`, its own connection,
    /// is the one shown, and a form `returns` there.
    pub fn come_from(&mut self, here: Option<i64>, returns: bool, cx: &mut Context<Self>) {
        self.returns = returns;
        if here.is_some() && self.form.is_none() {
            self.select(here, cx);
        }
    }

    /// Whatever is being connected to is let go: the person went back.
    pub fn stop_connecting(&mut self, cx: &mut Context<Self>) {
        if matches!(self.pending, Some(Ask::Open(..))) {
            self.pending = None;
        }
        // Nor does what stopped it wait there for the next try.
        if self.card.connecting() || self.card.stopped() {
            self.card.reset(cx);
            self.load_recent(cx);
        }
        cx.notify();
    }

    /// Shows what `ask` names. Before the list has arrived it waits for it.
    pub fn show(&mut self, ask: Ask, window: &mut Window, cx: &mut Context<Self>) {
        self.returns = false;
        let Some(saved) = &self.saved else {
            self.pending = Some(ask);
            return;
        };
        let find = |id: i64| saved.iter().find(|s| s.id == id).cloned();
        match ask {
            Ask::List => {}
            Ask::Open(id, then) => {
                if saved.iter().any(|s| s.id == id) {
                    self.close_form(window, cx);
                    self.select(Some(id), cx);
                    self.card.hold(then);
                    self.connect_shown(window, cx);
                }
            }
            Ask::New(url) => self.open_form(None, false, window, cx, |form, cx| {
                if let Some(url) = url {
                    // SEQUELIZER_DEV_PRESS=connect: Connect pressed once the
                    // URL is in. For development, never in normal use.
                    let connect =
                        crate::switches::var("SEQUELIZER_DEV_PRESS").as_deref() == Ok("connect");
                    form.drive(&url, connect, cx);
                }
            }),
            Ask::Edit(id) => {
                // The form edits its own copy until it is saved.
                if let Some(editing) = find(id) {
                    self.open_form(Some(editing), false, window, cx, |_, _| {});
                }
            }
        }
        cx.notify();
    }

    /// Back to the saved connection shown; with none saved the form stays.
    fn close_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saved.as_ref().is_some_and(|saved| !saved.is_empty()) {
            self.form = None;
            self.focus.focus(window, cx);
        }
        cx.notify();
    }

    /// The databases saved, as the form offers them to join.
    fn databases(&self) -> Vec<Database> {
        let saved = self.saved.as_deref().unwrap_or_default();
        self.groups
            .iter()
            .map(|group| {
                let members = || saved.iter().filter(|s| s.group.id == group.id);
                let environments = self
                    .in_pipeline(members().collect())
                    .into_iter()
                    .map(|s| &*s.environment.name)
                    .collect::<Vec<_>>()
                    .join(", ");
                let tables = members()
                    .filter_map(|s| self.tables_of(s.id))
                    .max()
                    .map_or_else(String::new, |n| format!(" · {}", plural(n, "table")));
                Database {
                    id: group.id,
                    // The form keeps its own list while it is open.
                    name: group.name.clone(),
                    alone: members().count() == 1,
                    detail: format!("{environments}{tables}").into(),
                }
            })
            .collect()
    }

    fn tables_of(&self, id: i64) -> Option<u64> {
        self.tables
            .iter()
            .find(|(saved, _)| *saved == id)
            .map(|(_, tables)| *tables)
    }

    /// `members` in the order the person's environments run.
    fn in_pipeline<'a>(&self, mut members: Vec<&'a SavedConnection>) -> Vec<&'a SavedConnection> {
        let position = |saved: &SavedConnection| {
            self.environments
                .iter()
                .position(|e| e.id == saved.environment.id)
                .unwrap_or(usize::MAX)
        };
        members.sort_by_key(|saved| (position(saved), saved.replica));
        members
    }

    fn open_form(
        &mut self,
        editing: Option<SavedConnection>,
        copy: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Form, &mut Context<Form>),
    ) {
        // A connection being made would take the window from the form.
        self.card.stop();
        // The form keeps its own list to pick from while it is open.
        let environments = self.environments.clone();
        let databases = self.databases();
        let first = self.saved.as_ref().is_none_or(Vec::is_empty);
        // The names in use, copied for the form: an edit keeps its own.
        let own = editing.as_ref().filter(|_| !copy).map(|saved| saved.id);
        let taken: Vec<Box<str>> = self
            .saved
            .iter()
            .flatten()
            .filter(|saved| Some(saved.id) != own)
            .map(|saved| saved.name.clone())
            .collect();
        let view = cx.new(|cx| {
            let mut form = Form::new(editing, environments, databases, first, cx);
            form.taken = taken;
            if copy {
                form.make_copy(cx);
            }
            form
        });
        let events = cx.subscribe_in(&view, window, |page, _, event: &FormEvent, window, cx| {
            page.form_event(event, window, cx);
        });
        self.form = Some(FormScreen {
            // A handle: the page and the subscription both refer to it.
            view: view.clone(),
            _events: events,
        });
        // Once subscribed: `then` may press a button, which says so.
        view.update(cx, |form, cx| {
            then(form, cx);
            dev_show(form, cx);
            form.focus(window, cx);
        });
        cx.notify();
    }

    fn form_event(&mut self, event: &FormEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            FormEvent::Cancelled => {
                self.close_form(window, cx);
                if std::mem::take(&mut self.returns) {
                    cx.emit(PageEvent::Done);
                }
            }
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
                // This window becomes its own.
                let here = window.window_handle().downcast();
                cx.defer(move |cx| windows::open_from(here, opening, Then::AsLeft, cx));
                self.form = None;
                self.focus.focus(window, cx);
                Self::reload(Some(saved.id), window, cx);
            }
            FormEvent::EnvironmentAdded => Self::reload(None, window, cx),
        }
    }

    fn selected_connection(&self) -> Option<&SavedConnection> {
        let id = self.selected?;
        self.saved.as_ref()?.iter().find(|s| s.id == id)
    }

    /// Shows saved connection `id`: its card starts over.
    fn select(&mut self, id: Option<i64>, cx: &mut Context<Self>) {
        if self.selected != id {
            self.selected = id;
            self.card.reset(cx);
            self.load_recent(cx);
        }
        cx.notify();
    }

    /// Whether a form is being filled in, or a connection made, which
    /// closing would lose.
    pub fn busy(&self) -> bool {
        let first = self.saved.as_ref().is_none_or(Vec::is_empty);
        (self.form.is_some() && !first)
            || self.card.connecting()
            || matches!(self.pending, Some(Ask::Open(..)))
    }

    /// Whether it is busy, or says why a connection couldn't be made.
    pub fn in_use(&self) -> bool {
        self.busy() || self.card.stopped()
    }

    #[cfg(all(test, feature = "server-tests"))]
    pub const fn connecting(&self) -> bool {
        self.card.connecting()
    }

    /// Reads the saved list again, keeping the selection.
    pub fn reread(window: &Window, cx: &Context<Self>) {
        Self::reload(None, window, cx);
    }

    /// The saved connections that have a window, marked in the list.
    pub fn set_open(&mut self, open: Vec<i64>, cx: &mut Context<Self>) {
        self.open = open;
        cx.notify();
    }
}

/// `SEQUELIZER_DEV_CONNECT=url|details[,environment[:<name>]|database]`:
/// the form on that tab, with that picker open and `name` typed in Find
/// or add. For screenshots, never in normal use.
fn dev_show(form: &mut Form, cx: &mut Context<Form>) {
    let Ok(spec) = crate::switches::var("SEQUELIZER_DEV_CONNECT") else {
        return;
    };
    // `add` presses Add environment instead: the form opens as it would.
    if spec.starts_with("add") {
        return;
    }
    let (tab, menu) = match spec.split_once(',') {
        Some((tab, menu)) => (tab, Some(menu)),
        None => (spec.as_str(), None),
    };
    let tab = match tab {
        "details" => Tab::Details,
        _ => Tab::Url,
    };
    let menu = menu.and_then(|menu| match menu.split_once(':').unwrap_or((menu, "")) {
        ("environment", name) => Some((Menu::Environment, name)),
        ("database", _) => Some((Menu::Database, "")),
        _ => None,
    });
    form.show(tab, menu, cx);
}

impl Render for Connections {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let first = self.saved.as_ref().is_some_and(Vec::is_empty);
        let trouble = cx.try_global::<crate::local::Trouble>();
        let main: AnyElement = match (trouble, &self.form, &self.saved) {
            (Some(trouble), ..) => Self::trouble_view(trouble, palette, cx).into_any_element(),
            // An entity handle is a cheap reference.
            (None, Some(form), _) => form.view.clone().into_any_element(),
            (None, None, Some(_)) => self.shown(palette, cx).into_any_element(),
            (None, None, None) => div().into_any_element(),
        };
        let is_troubled = trouble.is_some();
        let body = div()
            .flex_1()
            .min_h_0()
            .flex()
            .when(!first && !is_troubled && self.saved.is_some(), |d| {
                d.child(self.list(palette, cx))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .bg(rgb(if first { palette.input } else { palette.work }))
                    .child(main),
            );
        div()
            .ui()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.work))
            .text_color(rgb(palette.work_text))
            .body()
            .children((!self.over).then(|| Self::title_bar(palette, cx)))
            .child(body)
    }
}

impl Connections {
    /// The window's bar: the app's name, and light or dark.
    fn title_bar(palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let (look, look_label) = match theme::look(cx) {
            theme::Appearance::Light => (Icon::Moon, "Dark"),
            theme::Appearance::Dark => (Icon::Sun, "Light"),
        };
        div()
            .id("connections-bar")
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
            .px(px(S4))
            .bg(rgb(palette.title_bar))
            .border_b_1()
            .border_color(rgb(palette.border))
            .text_color(rgb(palette.title_text))
            // The traffic lights, which the system draws, are on the left.
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(mark(16., palette))
                    .child(div().medium().child("Sequelizer")),
            )
            .child(
                div().flex_1().flex().justify_end().child(
                    icon_button("look", look, palette.muted, palette)
                        .tooltip(tip(look_label, None))
                        .on_click(|_, _, cx| theme::toggle(cx)),
                ),
            )
    }

    /// New connection, every saved database with its environments, and
    /// Settings at the foot.
    fn list(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let saved = self.saved.as_deref().unwrap_or_default();
        let adding = self
            .form
            .as_ref()
            .is_some_and(|form| !form.view.read(cx).is_edit());
        let (ink, edge) = if adding {
            (palette.accent, palette.accent)
        } else {
            (palette.work_text, palette.line)
        };
        let new = div()
            .id("new-connection")
            .h(px(34.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(S2))
            .px(px(S3))
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(edge))
            .bg(rgb(palette.work))
            .text_color(rgb(ink))
            .medium()
            .cursor_pointer()
            .hover(|s| s.border_color(rgb(palette.accent)))
            .child(icon(Icon::Plus, 14., ink))
            .child("New connection")
            .on_click(cx.listener(|page, _, window, cx| {
                page.show(Ask::New(None), window, cx);
            }));
        // Databases in the order their connections were last used.
        let groups = saved.iter().fold(Vec::<i64>::new(), |mut seen, s| {
            if !seen.contains(&s.group.id) {
                seen.push(s.group.id);
            }
            seen
        });
        let count = groups.len();
        let shown = self.form.is_none().then_some(self.selected).flatten();
        let databases = groups
            .into_iter()
            .filter_map(|group| self.database(group, shown, palette, cx));
        let heading = div()
            .flex()
            .items_center()
            .px(px(S1))
            .pt(px(S4))
            .pb(px(S1))
            .caption()
            .medium()
            .text_color(rgb(palette.muted))
            .child(div().flex_1().child("Connections"))
            .child(div().tabular().child(count.to_string()));
        div()
            .w(px(LIST))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(rgb(palette.tree))
            .border_r_1()
            .border_color(rgb(palette.border))
            .text_color(rgb(palette.tree_text))
            .child(
                div()
                    .id("connections-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(HAIR))
                    .px(px(S3))
                    .pt(px(S3))
                    .child(new)
                    .child(heading)
                    .children(databases),
            )
            .child(
                div()
                    .flex_none()
                    .px(px(S2))
                    .py(px(S2))
                    .border_t_1()
                    .border_color(rgb(palette.line))
                    .children(crate::update::notice(palette, cx))
                    .child(Self::settings_row(palette, cx)),
            )
    }

    /// Settings, at the list's foot.
    fn settings_row(palette: &Palette, cx: &Context<Self>) -> gpui::Stateful<Div> {
        div()
            .id("connections-settings")
            .h(px(32.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(S2))
            .px(px(S3))
            .rounded(px(RADIUS))
            .small()
            .text_color(rgb(palette.muted))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(palette.hover_side)))
            .child(icon(Icon::Gear, 14., palette.muted))
            .child(div().flex_1().child("Settings"))
            .child(div().caption().child("⌘,"))
            .on_click(cx.listener(|_, _, _, cx| {
                windows::show_settings(crate::settings::Page::General, cx);
            }))
    }

    /// One database in the list, on one line: its engine's mark and its
    /// name, nothing else (the person asked, 2026-12-22). Its
    /// environments are picked beside the list, where there is room. The
    /// one shown is lifted onto the page's white.
    fn database(
        &self,
        group: i64,
        shown: Option<i64>,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let saved = self.saved.as_deref().unwrap_or_default();
        let members = self.in_pipeline(saved.iter().filter(|s| s.group.id == group).collect());
        let first = members.first()?;
        let on = members.iter().any(|s| Some(s.id) == shown);
        // The row shows the environment used last.
        let recent = members
            .iter()
            .max_by_key(|s| s.last_used_at)
            .map_or(first.id, |s| s.id);
        Some(
            div()
                .id(("database", u64::try_from(group).unwrap_or_default()))
                .debug_selector(move || format!("database-{group}"))
                .h(px(36.))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(S2))
                .px(px(S2))
                .rounded(px(RADIUS))
                .border_1()
                .cursor_pointer()
                .when(on, |d| {
                    d.bg(rgb(palette.work)).border_color(rgb(palette.line))
                })
                .when(!on, |d| {
                    d.border_color(gpui::transparent_black())
                        .hover(|s| s.bg(rgb(palette.hover_side)))
                })
                .on_click(cx.listener(move |page, event: &ClickEvent, window, cx| {
                    page.form = None;
                    // Its other environments stay a press away once shown.
                    page.pressed(recent, event, window, cx);
                    page.focus.focus(window, cx);
                }))
                .child(engine_mark(first.engine, 22., palette))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(rgb(palette.work_text))
                        .when(on, Type::medium)
                        .child(SharedString::from(first.group.name.to_string())),
                ),
        )
    }
}

/// An engine's mark: its logo on a pine tile, whichever engine it is.
pub fn engine_mark(engine: Engine, size: f32, palette: &Palette) -> Div {
    engine_logo(engine, size, size * 0.66, 0x00FF_FFFF)
        .rounded(px(size * 0.24))
        .bg(rgb(palette.logo))
}

/// The engine's logo alone, for a ground that is pine already (the rail),
/// where a tile would be a patch.
pub fn engine_on_rail(engine: Engine, size: f32) -> Div {
    engine_logo(engine, size, size, 0x00FF_FFFF)
}

/// A logo `inner` points big in the middle of `size`.
fn engine_logo(engine: Engine, size: f32, inner: f32, ink: u32) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(
            svg()
                .path(crate::assets::engine_logo(engine))
                .size(px(inner))
                .flex_none()
                .text_color(rgb(ink)),
        )
}

/// "1 table", "64 tables".
pub fn plural(n: u64, one: &str) -> String {
    match n {
        1 => format!("1 {one}"),
        n => format!("{} {one}s", crate::units::grouped(n)),
    }
}

#[cfg(test)]
mod tests {
    use super::plural;

    #[test]
    fn counts_read_as_words() {
        assert_eq!(plural(1, "table"), "1 table");
        assert_eq!(plural(64, "table"), "64 tables");
        assert_eq!(plural(0, "table"), "0 tables");
    }
}
