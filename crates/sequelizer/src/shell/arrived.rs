//! A database's own page: what its window opens on (the boards' "Opening a
//! database"; there is no Home, the person decided, 2026-12-23). Its
//! tables, most used first, from one read of the catalog and the activity
//! statistics (no row is read); what this login may not open, with the
//! line that would allow it; the server's other databases when this one
//! has no table; and one offer to describe it with AI, gone for good once
//! declined (`meaning`, which the page then shows: what the database is, what
//! only the person would know, its words and schemas). For a connection just saved, also what it was saved as,
//! renamed or moved to another environment in place.

use gpui::{
    AnyElement, ClipboardItem, Context, Div, Entity, EventEmitter, FocusHandle, Focusable,
    IntoElement, ParentElement, Render, SharedString, Styled, Subscription, Task, Window, div,
    prelude::*, px, rgb,
};
use sequelizer_context::Name;
use sequelizer_engine::arrival::{Arrival, Elsewhere, Held, Listed};
use sequelizer_engine::{AiAccess, Dialect, Protection, told_by};
use sequelizer_store::{Environment, SavedConnection, Scope, database_key};

use super::import::{self, Brought, Import, ImportEvent, ImportInto};
use crate::assets::Icon;
use crate::db::Connection;
use crate::field::{FieldEvent, TextField};
use crate::local::Local;
use crate::motion::{Refresh, soon};
use crate::shell::meaning::{Meaning, MeaningEvent, Stage};
use crate::theme::size::{
    CARD_HEAD, CARD_ROW, HAIR, ICON, ICON_SMALL, PAGE, RADIUS, RADIUS_LARGE, RADIUS_SMALL, S1, S2,
    S3, S4, TIGHT,
};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, dot, icon, icon_button, popover_shadow, tip};
use crate::units;

/// What the page asks the workspace to do.
pub(super) enum ArrivedEvent {
    /// Ask about it: the assistant.
    Ask,
    /// A new, empty query tab.
    NewQuery,
    /// A query tab with a first table to change and run.
    CreateTable,
    /// A file to import into a new table is to be chosen.
    ImportFile,
    /// An import is to be checked or run on the connection.
    Import(Entity<Import>),
    /// An import made this table.
    Imported { schema: Box<str>, name: Box<str> },
    /// Read its tables again.
    Refresh,
    /// A table pressed: its tab.
    OpenTable { schema: Box<str>, name: Box<str> },
    /// A schema pressed: its tables in the list beside.
    ShowSchema(Box<str>),
    /// A described table pressed: its Meaning.
    Meaning(Name),
    /// Something kept pressed: where it lives.
    OpenKept(sequelizer_store::KeptAs),
    /// A described schema pressed: its page.
    AboutSchema(Box<str>),
    /// The diagram of the schema listed beside.
    Diagram,
    /// Another database on this server pressed.
    Switch(Box<str>),
    /// The saved connection was renamed or moved: the window's copy.
    Changed(Box<SavedConnection>),
}

/// What the page is opened with. The server's side of it comes with the
/// connection, which may still be opening.
pub(super) struct Opened {
    /// What the window calls the connection.
    pub label: Box<str>,
    /// The saved connection, and whether it was saved just now.
    pub saved: Option<(SavedConnection, bool)>,
}

enum Read {
    /// No connection yet: the window says how that is going.
    Waiting,
    /// Kept so the read isn't dropped; replaced when it answers.
    Reading {
        _task: Task<()>,
    },
    Ready(Arrival),
    Failed(SharedString),
}

/// The note of what a new connection was saved as, and its changes.
enum Toast {
    Hidden,
    Shown,
    Renaming {
        field: Entity<TextField>,
        _events: Subscription,
    },
    /// The environments to move it to, once read.
    Choosing(Vec<Environment>),
    /// Out of a protected environment: the database's name, typed.
    Confirming {
        to: Environment,
        field: Entity<TextField>,
        _events: Subscription,
    },
    /// What couldn't be kept.
    Failed(SharedString),
}

pub(super) struct ArrivedView {
    focus: FocusHandle,
    label: Box<str>,
    database: SharedString,
    /// "PostgreSQL 16.4".
    server: SharedString,
    login: SharedString,
    saved: Option<SavedConnection>,
    read: Read,
    /// Whether to offer to describe it: nothing is known about it yet,
    /// and the offer was never declined.
    /// `None` while the store is being asked.
    offer: Option<bool>,
    /// The line that allows the rest is on the clipboard.
    copied: bool,
    toast: Toast,
    /// Puts the note away by itself, unless something is being changed.
    leaving: Option<Task<()>>,
    /// What is known about the database, once connected: the window's, so
    /// a description goes on with this page closed.
    meaning: Option<(Entity<Meaning>, [Subscription; 2])>,
    /// A read under way while the last one is shown.
    again: Option<Task<()>>,
    /// The Import dialog, while open.
    import: Option<(Entity<Import>, Subscription)>,
}

impl EventEmitter<ArrivedEvent> for ArrivedView {}

impl Focusable for ArrivedView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ArrivedView {
    /// Whether there is something to show: its tables, or why not.
    pub(super) const fn is_read(&self) -> bool {
        !matches!(self.read, Read::Reading { .. } | Read::Waiting)
    }

    pub(super) fn new(opened: Opened, cx: &Context<Self>) -> Self {
        let (saved, new) = opened
            .saved
            .map_or((None, false), |(saved, new)| (Some(saved), new));
        Self {
            focus: cx.focus_handle(),
            label: opened.label,
            database: SharedString::default(),
            server: SharedString::default(),
            login: SharedString::default(),
            saved,
            read: Read::Waiting,
            offer: None,
            copied: false,
            toast: if new { Toast::Shown } else { Toast::Hidden },
            leaving: new.then(|| Self::leave(cx)),
            meaning: None,
            again: None,
            import: None,
        }
    }

    /// Asks for a file, and opens Import on it: its rows go into a new
    /// table at `place`.
    pub(super) fn choose_import(
        &mut self,
        place: ImportInto,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // SEQUELIZER_DEV_DATA_OPEN=import:<path> is the file, without the
        // open panel. For development, never in normal use.
        let given = crate::switches::var("SEQUELIZER_DEV_DATA_OPEN").ok();
        if let Some((_, path)) = given.as_deref().and_then(|v| v.split_once(':')) {
            self.read_import(path.into(), place, window, cx);
        } else {
            import::choose_file(window, cx, |view: &mut Self, path, window, cx| {
                view.read_import(path, place, window, cx);
            });
        }
    }

    /// The Import dialog, while open.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn importing(&self) -> Option<&Entity<Import>> {
        self.import.as_ref().map(|(dialog, _)| dialog)
    }

    /// Opens Import on `path`.
    pub(super) fn read_import(
        &mut self,
        path: std::path::PathBuf,
        place: ImportInto,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dialog = cx.new(|cx| Import::new(path, place, window, cx));
        let events = cx.subscribe_in(&dialog, window, |view, dialog, event, window, cx| {
            match event {
                ImportEvent::Run => cx.emit(ArrivedEvent::Import(Entity::clone(dialog))),
                ImportEvent::Closed(brought) => {
                    view.import = None;
                    view.focus.focus(window, cx);
                    if let Brought::Table { schema, name } = brought {
                        // The event's own copies.
                        cx.emit(ArrivedEvent::Imported {
                            schema: schema.clone(),
                            name: name.clone(),
                        });
                    }
                    cx.notify();
                }
            }
        });
        self.import = Some((dialog, events));
        cx.notify();
    }

    /// What the window's connection was saved as, now.
    pub(super) fn set_saved(&mut self, saved: Option<SavedConnection>, cx: &mut Context<Self>) {
        self.saved = saved;
        cx.notify();
    }

    /// Shows what `meaning` knows.
    pub(super) fn set_meaning(&mut self, meaning: Entity<Meaning>, cx: &mut Context<Self>) {
        let seen = cx.observe(&meaning, |_, _, cx| cx.notify());
        let asked = cx.subscribe(&meaning, |_, _, event, cx| {
            match event {
                // The events' own copies.
                MeaningEvent::Open(table) => cx.emit(ArrivedEvent::Meaning(table.clone())),
                MeaningEvent::OpenKept(what) => cx.emit(ArrivedEvent::OpenKept(*what)),
                MeaningEvent::About(schema) => cx.emit(ArrivedEvent::AboutSchema(schema.clone())),
                _ => {}
            }
        });
        self.meaning = Some((meaning, [seen, asked]));
        cx.notify();
    }

    fn stage(&self, cx: &gpui::App) -> Stage {
        self.meaning
            .as_ref()
            .map_or(Stage::Nothing, |(meaning, _)| meaning.read(cx).stage())
    }

    /// Set while no model answers.
    fn unset(&self, cx: &gpui::App) -> Option<super::assistant::unset::Unset> {
        self.meaning.as_ref()?.0.read(cx).unset()
    }

    /// Describe it, or Describe again: what would be read is said first.
    fn describe(&self, cx: &mut Context<Self>) {
        if let Some((meaning, _)) = &self.meaning {
            meaning.update(cx, Meaning::set_up);
        }
    }

    /// Reads the database at first sight: one round trip.
    pub(super) fn load(&mut self, connection: &Connection, cx: &mut Context<Self>) {
        let moved = *self.database != *connection.database();
        self.database = SharedString::from(connection.database().to_owned());
        self.login = SharedString::from(connection.user().to_owned());
        self.server = connection.engine_said().into();
        self.copied = false;
        self.read_offer(cx);
        let reading = connection.arrival();
        let task = cx.spawn(async move |view, cx| {
            let read = reading.await;
            view.update(cx, |view, cx| {
                view.again = None;
                view.read = match read {
                    Ok(arrival) => Read::Ready(arrival),
                    Err(error) => Read::Failed(error.to_string().into()),
                };
                // SEQUELIZER_DEV_TOAST=move presses Change environment,
                // for screenshots. For development, never in normal use.
                if crate::switches::var("SEQUELIZER_DEV_TOAST").is_ok_and(|t| t.starts_with("move"))
                {
                    Self::start_choosing(cx);
                }
                // SEQUELIZER_DEV_DATA_OPEN=import:<file> presses Import a
                // CSV on an empty database, for the same.
                if matches!(&view.read, Read::Ready(arrival) if arrival.tables == 0)
                    && crate::switches::var("SEQUELIZER_DEV_DATA_OPEN")
                        .is_ok_and(|open| open.starts_with("import"))
                {
                    cx.emit(ArrivedEvent::ImportFile);
                }
                cx.notify();
            })
            .ok();
        });
        // What was shown stays until the new read comes: no flash.
        if matches!(self.read, Read::Ready(_)) && !moved {
            self.again = Some(task);
        } else {
            self.read = Read::Reading { _task: task };
        }
        cx.notify();
    }

    /// For tests: the tables and whether to offer are both read.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) const fn is_ready(&self) -> bool {
        matches!(self.read, Read::Ready(_)) && self.offer.is_some()
    }

    /// Where what is known about the database is kept: with all its
    /// environments, or under the connection's own name.
    fn key(&self) -> (Box<str>, Box<str>) {
        self.saved
            .as_ref()
            .filter(|saved| *saved.database == *self.database)
            .map_or_else(
                // The store's job takes its own copies.
                || (Box::clone(&self.label), (*self.database).into()),
                |saved| (database_key(saved.group.id).into(), Box::default()),
            )
    }

    fn read_offer(&mut self, cx: &Context<Self>) {
        self.offer = None;
        let key = self.key();
        let asked = cx.global::<Local>().ask(move |store| {
            let scope = Scope {
                connection: &key.0,
                database: &key.1,
            };
            Ok::<_, sequelizer_store::Error>(
                store.setting(&declined(&key))?.is_none()
                    && store.knowledge_history(scope, 1)?.is_empty(),
            )
        });
        cx.spawn(async move |view, cx| {
            // Unreadable: nothing is offered; the store said why.
            let offer = matches!(asked.await, Some(Ok(true)));
            view.update(cx, |view, cx| {
                view.offer = Some(offer);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Not now: never offered again on this database.
    fn decline(&mut self, cx: &mut Context<Self>) {
        self.offer = Some(false);
        let key = self.key();
        cx.global::<Local>().send(move |store| {
            // Not kept, it is only offered once more.
            store.set_setting(&declined(&key), "yes").ok();
        });
        cx.notify();
    }

    // ---- The toast's changes ----

    /// Says what it is saved as, for a while.
    fn say_saved(&mut self, cx: &mut Context<Self>) {
        self.toast = Toast::Shown;
        self.leaving = Some(Self::leave(cx));
        cx.notify();
    }

    fn leave(cx: &Context<Self>) -> Task<()> {
        cx.spawn(async move |view, cx| {
            cx.background_executor().timer(READ).await;
            view.update(cx, |view, cx| {
                if matches!(view.toast, Toast::Shown) {
                    view.toast = Toast::Hidden;
                    cx.notify();
                }
            })
            // The page closed meanwhile.
            .ok();
        })
    }

    fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(saved) = &self.saved else {
            return;
        };
        let name = saved.group.name.to_string();
        let field = cx.new(|cx| TextField::new(&name, cx).mono());
        let events = cx.subscribe_in(&field, window, |view, _, event, _, cx| {
            if let FieldEvent::Submit = event {
                view.rename(cx);
            }
        });
        let place = field.read(cx).focus_handle(cx);
        window.focus(&place, cx);
        self.toast = Toast::Renaming {
            field,
            _events: events,
        };
        cx.notify();
    }

    /// The database's new name, kept; a blank one changes nothing.
    fn rename(&mut self, cx: &mut Context<Self>) {
        let (Toast::Renaming { field, .. }, Some(saved)) = (&self.toast, &self.saved) else {
            return;
        };
        let name: Box<str> = field.read(cx).text().trim().into();
        if name.is_empty() {
            self.say_saved(cx);
            return;
        }
        let group = saved.group.id;
        // The store's job keeps its own copy; the view keeps the other.
        let kept_name = Box::clone(&name);
        let renaming = cx
            .global::<Local>()
            .ask(move |store| store.rename_group(group, &kept_name));
        cx.spawn(async move |view, cx| {
            let renamed = renaming.await;
            view.update(cx, |view, cx| {
                match renamed {
                    Some(Ok(true)) => {
                        if let Some(saved) = &mut view.saved {
                            saved.group.name = name;
                        }
                        view.say_saved(cx);
                        view.changed(cx);
                    }
                    _ => {
                        view.toast = Toast::Failed("The name wasn't kept: try another.".into());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn start_choosing(cx: &Context<Self>) {
        let reading = cx.global::<Local>().ask(|store| store.environments());
        cx.spawn(async move |view, cx| {
            let environments = match reading.await {
                Some(Ok(environments)) => environments,
                // Unreadable: nothing to offer; the store said why.
                _ => Vec::new(),
            };
            view.update(cx, |view, cx| {
                // SEQUELIZER_DEV_TOAST=move:<environment> then presses it
                // (one that isn't leaving production). For development.
                let pressed = crate::switches::var("SEQUELIZER_DEV_TOAST")
                    .ok()
                    .and_then(|given| {
                        let name = given.strip_prefix("move:")?.to_owned();
                        environments.iter().find(|e| *e.name == *name).cloned()
                    });
                view.toast = Toast::Choosing(environments);
                if let Some(to) = pressed {
                    view.move_to(to, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// An environment pressed. Out of a protected one, the database's
    /// name is typed first.
    fn choose(&mut self, to: Environment, window: &mut Window, cx: &mut Context<Self>) {
        let leaving = self
            .saved
            .as_ref()
            .is_some_and(|s| s.environment.is_protected() && !to.is_protected());
        if !leaving {
            self.move_to(to, cx);
            return;
        }
        let field = cx.new(|cx| TextField::new("", cx).mono());
        let events = cx.subscribe_in(&field, window, |view, _, event, _, cx| match event {
            FieldEvent::Submit => view.confirm(cx),
            FieldEvent::Changed => cx.notify(),
        });
        let place = field.read(cx).focus_handle(cx);
        window.focus(&place, cx);
        self.toast = Toast::Confirming {
            to,
            field,
            _events: events,
        };
        cx.notify();
    }

    /// Whether the database's name is typed, to leave protected.
    fn confirmed(&self, cx: &gpui::App) -> bool {
        match &self.toast {
            Toast::Confirming { field, .. } => field.read(cx).text().trim() == &*self.database,
            _ => false,
        }
    }

    fn confirm(&mut self, cx: &Context<Self>) {
        if !self.confirmed(cx) {
            return;
        }
        if let Toast::Confirming { to, .. } = std::mem::replace(&mut self.toast, Toast::Shown) {
            self.move_to(to, cx);
        }
    }

    fn move_to(&self, to: Environment, cx: &Context<Self>) {
        let Some(saved) = &self.saved else {
            return;
        };
        let (connection, environment) = (saved.id, to.id);
        let moving = cx
            .global::<Local>()
            .ask(move |store| store.move_connection(connection, environment));
        cx.spawn(async move |view, cx| {
            let moved = moving.await;
            view.update(cx, |view, cx| {
                match moved {
                    Some(Ok(access)) => view.moved(to, access, cx),
                    _ => {
                        view.toast = Toast::Failed("The environment wasn't changed.".into());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn moved(&mut self, to: Environment, access: AiAccess, cx: &mut Context<Self>) {
        if let Some(saved) = &mut self.saved {
            saved.environment = to;
            saved.ai_access = access;
        }
        self.say_saved(cx);
        self.changed(cx);
    }

    /// Tells the window, and every Home, what the connection is now.
    fn changed(&self, cx: &mut Context<Self>) {
        if let Some(saved) = &self.saved {
            // The window keeps its own copy of the settings.
            cx.emit(ArrivedEvent::Changed(Box::new(saved.clone())));
        }
        cx.defer(crate::windows::saved_changed);
    }

    // ---- Drawing ----

    fn header(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let holds = match &self.read {
            Read::Ready(arrival) => format!(
                "{} · {} · ",
                units::bytes(arrival.bytes),
                if arrival.tables == 0 {
                    "no tables".to_owned()
                } else {
                    units::count(arrival.tables, "table", "tables")
                }
            ),
            Read::Waiting | Read::Reading { .. } | Read::Failed(_) => String::new(),
        };
        div()
            .debug_selector(|| "page-head".to_owned())
            .flex_none()
            .flex()
            .items_center()
            .gap(px(S2))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(HAIR))
                    .child(div().heading().truncate().child(self.database.clone()))
                    .child(
                        div()
                            .body()
                            .tabular()
                            .truncate()
                            .text_color(rgb(palette.muted))
                            .child(if self.login.is_empty() {
                                // A lake in a file asks for no login.
                                format!("{} · {}", self.server, holds.trim_end_matches(" · "))
                            } else {
                                format!("{} · {holds}as {}", self.server, self.login)
                            }),
                    ),
            )
            .child(
                Button::new("page-query", "New query")
                    .icon(Icon::Code)
                    .render(palette)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ArrivedEvent::NewQuery))),
            )
            .when(
                matches!(&self.read, Read::Ready(arrival) if arrival.tables > 0),
                |d| {
                    d.child(
                        Button::new("page-diagram", "Diagram")
                            .icon(Icon::Steps)
                            .render(palette)
                            .debug_selector(|| "page-diagram".to_owned())
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ArrivedEvent::Diagram))),
                    )
                },
            )
            .children(self.ai_on(cx).then(|| {
                Button::new("page-ask", "Ask about it")
                    .icon(Icon::Chat)
                    .render(palette)
                    .debug_selector(|| "page-ask".to_owned())
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ArrivedEvent::Ask)))
            }))
            .children(self.what_changed(palette, cx))
            .children(self.describes(palette, cx))
            .child(
                Refresh::new("page-refresh", "Read its tables again")
                    .busy(self.again.is_some() || matches!(self.read, Read::Reading { .. }))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ArrivedEvent::Refresh))),
            )
    }

    /// Whether AI is on for this connection.
    fn ai_on(&self, cx: &gpui::App) -> bool {
        crate::ai_switch::on(self.saved.as_ref().map(|saved| saved.id), cx)
    }

    /// "What it changed", once it is described: the person's questions,
    /// asked again with what is known now.
    fn what_changed(&self, palette: &Palette, cx: &Context<Self>) -> Option<impl IntoElement> {
        (self.ai_on(cx) && self.stage(cx) == Stage::Described).then(|| {
            Button::new("page-changed", "What it changed")
                .icon(Icon::Scales)
                .render(palette)
                .debug_selector(|| "page-changed".to_owned())
                .on_click(cx.listener(|view, _, _, cx| {
                    if let Some((meaning, _)) = &view.meaning {
                        meaning.update(cx, Meaning::open_asked);
                    }
                }))
        })
    }

    /// Describe it, or Describe again; not while the offer below says it.
    fn describes(&self, palette: &Palette, cx: &Context<Self>) -> Option<impl IntoElement> {
        if !self.ai_on(cx) {
            return None;
        }
        let words = match (self.stage(cx), self.offer) {
            (Stage::Described, _) => "Describe again",
            (Stage::Nothing, Some(false)) => "Describe it",
            _ => return None,
        };
        Some(
            Button::new("page-describe-again", words)
                .icon(Icon::Sparkle)
                .render(palette)
                .debug_selector(|| "page-describe-again".to_owned())
                .on_click(cx.listener(|view, _, _, cx| view.describe(cx))),
        )
    }

    fn body(&self, palette: &Palette, cx: &Context<Self>) -> Vec<AnyElement> {
        match &self.read {
            Read::Waiting | Read::Reading { .. } => {
                vec![soon("page-reading", muted("Reading its tables…", palette)).into_any_element()]
            }
            Read::Failed(why) => {
                vec![muted(&format!("Couldn't read its tables: {why}"), palette).into_any_element()]
            }
            Read::Ready(arrival) if arrival.tables == 0 => {
                Self::empty(&arrival.elsewhere, palette, cx)
            }
            Read::Ready(arrival) => {
                let closed = arrival.tables.saturating_sub(arrival.readable);
                let band = match &arrival.allow {
                    Some(allow) => {
                        Some(self.limited(arrival.readable, arrival.tables, allow, palette, cx))
                    }
                    None if self.offer == Some(true)
                        && self.stage(cx) == Stage::Nothing
                        && self.ai_on(cx) =>
                    {
                        Some(self.offered(palette, cx))
                    }
                    None => None,
                };
                let head = if arrival.by_use() {
                    "Most used first"
                } else {
                    "Largest first"
                };
                if let Some(schemas) = arrival.by_schema() {
                    // Far too many to list: the busiest, then where the rest are.
                    let first = arrival.listed.iter().filter(|table| table.readable);
                    let first: Vec<_> = first.take(BUSIEST).collect();
                    let tables = (!first.is_empty())
                        .then(|| table_list(head, &first, 0, arrival, palette, cx));
                    let more = arrival
                        .schemas_in_all
                        .saturating_sub(u64::try_from(schemas.len()).unwrap_or(u64::MAX));
                    return band
                        .into_iter()
                        .chain(tables)
                        .chain([schema_list(schemas, more, palette, cx)])
                        .collect();
                }
                let (open, shut): (Vec<_>, Vec<_>) =
                    arrival.listed.iter().partition(|table| table.readable);
                let head = if shut.is_empty() {
                    head
                } else {
                    "You may open"
                };
                let more = |listed: &[&Listed], of: u64| {
                    of.saturating_sub(u64::try_from(listed.len()).unwrap_or(of))
                };
                let (more_open, more_shut) = (more(&open, arrival.readable), more(&shut, closed));
                band.into_iter()
                    .chain(
                        (!open.is_empty())
                            .then(|| table_list(head, &open, more_open, arrival, palette, cx)),
                    )
                    .chain(
                        (!shut.is_empty()).then(|| {
                            table_list("Names only", &shut, more_shut, arrival, palette, cx)
                        }),
                    )
                    .collect()
            }
        }
    }

    /// Nothing in here: the server's other databases, since the wrong one
    /// is the usual reason.
    fn empty(others: &[Elsewhere], palette: &Palette, cx: &Context<Self>) -> Vec<AnyElement> {
        let said = if others.is_empty() {
            "No tables in here yet."
        } else {
            "No tables in here yet. Did you mean another database on this server?"
        };
        let list = (!others.is_empty()).then(|| {
            card(palette)
                .child(list_head("Also on this server", (false, false), palette))
                .children(others.iter().enumerate().map(|(i, other)| {
                    let name = Box::clone(&other.name);
                    let selector = format!("elsewhere-{name}");
                    list_row(("elsewhere", i), palette)
                        .debug_selector(move || selector)
                        .cursor_pointer()
                        .hover(|row| row.bg(rgb(palette.hover)))
                        .child(icon(Icon::Database, ICON, palette.muted))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .medium()
                                .child(SharedString::from(other.name.to_string())),
                        )
                        .child(figure(units::bytes(other.bytes)))
                        .child(icon(Icon::ChevronRight, ICON_SMALL, palette.muted))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(ArrivedEvent::Switch(Box::clone(&name)));
                        }))
                }))
                .into_any_element()
        });
        let start = div()
            .flex()
            .items_center()
            .gap(px(S3))
            .text_color(rgb(palette.muted))
            .child("Or start here:")
            .child(
                Button::new("page-create", "Create a table")
                    .icon(Icon::Code)
                    .render(palette)
                    .debug_selector(|| "page-create".to_owned())
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ArrivedEvent::CreateTable))),
            )
            .child(
                Button::new("page-import", "Import a CSV")
                    .icon(Icon::Download)
                    .render(palette)
                    .debug_selector(|| "page-import".to_owned())
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ArrivedEvent::ImportFile))),
            )
            .into_any_element();
        std::iter::once(div().prose().child(said).into_any_element())
            .chain(list)
            .chain([start])
            .collect()
    }

    /// The one offer: describe it with AI, or never be asked again.
    fn offered(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        band(
            Icon::Sparkle,
            "Let AI describe all of it",
            "What each table, column and code means. You can do it any time.",
            palette,
        )
        .child(
            Button::new("page-not-now", "Not now")
                .kind(Kind::Quiet)
                .render(palette)
                .debug_selector(|| "page-not-now".to_owned())
                .on_click(cx.listener(|view, _, _, cx| view.decline(cx))),
        )
        .child(match self.unset(cx) {
            Some(unset) => unset.button(Kind::Primary, palette),
            None => Button::new("page-describe", "Describe it")
                .kind(Kind::Primary)
                .render(palette)
                .debug_selector(|| "page-describe".to_owned())
                .on_click(cx.listener(|view, _, _, cx| view.describe(cx))),
        })
        .into_any_element()
    }

    fn limited(
        &self,
        readable: u64,
        tables: u64,
        allow: &str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let which = if readable == 0 {
            format!("{} may open none of the {tables} tables", self.login)
        } else {
            format!("{} may open {readable} of {tables} tables", self.login)
        };
        let sql = allow.to_owned();
        band(
            Icon::Lock,
            &which,
            "An admin can allow the rest, for reading only. The lines to send them are ready.",
            palette,
        )
        .child(
            Button::new(
                "page-allow",
                if self.copied {
                    "Copied"
                } else {
                    "Copy the GRANT"
                },
            )
            .icon(Icon::Copy)
            .render(palette)
            .on_click(cx.listener(move |view, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(sql.clone()));
                view.copied = true;
                cx.notify();
            })),
        )
        .into_any_element()
    }

    /// What a new connection was saved as, with Rename and Change
    /// environment.
    fn toast(&self, palette: &Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let saved = self.saved.as_ref()?;
        let body = match &self.toast {
            Toast::Hidden => return None,
            Toast::Shown => Self::saved_as(saved, None, palette, cx),
            Toast::Failed(why) => Self::saved_as(saved, Some(why.clone()), palette, cx),
            Toast::Renaming { field, .. } => Self::renaming(field, palette, cx),
            Toast::Choosing(environments) => Self::choosing(saved, environments, palette, cx),
            Toast::Confirming { to, field, .. } => self.confirming(saved, to, field, palette, cx),
        };
        Some(
            div()
                .absolute()
                .right(px(24.))
                .bottom(px(S4))
                .w(px(460.))
                .p(px(S3))
                .rounded(px(RADIUS_LARGE))
                .border_1()
                .border_color(rgb(palette.border))
                .bg(rgb(palette.work))
                .shadow(popover_shadow(palette))
                .child(body)
                .into_any_element(),
        )
    }

    /// Saved as, what the environment was guessed from (or what failed),
    /// Rename and Change environment.
    fn saved_as(
        saved: &SavedConnection,
        failed: Option<SharedString>,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let guessed = guessed_from(&saved.host, &saved.database)
            .filter(|_| {
                Protection::guess(&saved.host, &saved.database)
                    == Some(saved.environment.protection)
            })
            .map_or_else(
                || format!("In {}", saved.environment.name),
                |word| format!("{} guessed from {word}", saved.environment.name),
            );
        div()
            .flex()
            .items_center()
            .gap(px(S2))
            .child(
                div()
                    .size(px(20.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(rgb(palette.ok))
                    .child(icon(Icon::Check, 12., palette.work)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(HAIR))
                    .child(
                        div().flex().gap(px(S1)).child("Saved as").child(
                            // Drawn from the page's own copy.
                            div()
                                .mono()
                                .semibold()
                                .truncate()
                                .child(SharedString::from(saved.group.name.to_string())),
                        ),
                    )
                    .child(
                        div()
                            .caption()
                            .text_color(rgb(if failed.is_some() {
                                palette.danger
                            } else {
                                palette.muted
                            }))
                            .child(failed.unwrap_or_else(|| guessed.into())),
                    ),
            )
            .child(
                Button::new("arrived-rename", "Rename")
                    .small()
                    .render(palette)
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.start_rename(window, cx);
                    })),
            )
            .child(
                Button::new("arrived-environment", "Change environment")
                    .small()
                    .render(palette)
                    .on_click(cx.listener(|_, _, _, cx| Self::start_choosing(cx))),
            )
            .child(
                icon_button("arrived-close", Icon::Close, palette.muted, palette)
                    .debug_selector(|| "arrived-close".to_owned())
                    .tooltip(tip("Put this away", None))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.toast = Toast::Hidden;
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    fn renaming(field: &Entity<TextField>, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        div()
            .flex()
            .items_center()
            .gap(px(S2))
            .child(div().flex_none().child("Database"))
            // Entity handles are cheap references.
            .child(div().flex_1().min_w_0().child(field.clone()))
            .child(back("arrived-rename-cancel", palette, cx))
            .child(
                Button::new("arrived-rename-save", "Save name")
                    .kind(Kind::Primary)
                    .small()
                    .render(palette)
                    .on_click(cx.listener(|view, _, _, cx| view.rename(cx))),
            )
            .into_any_element()
    }

    fn choosing(
        saved: &SavedConnection,
        environments: &[Environment],
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let pills = environments
            .iter()
            .filter(|e| e.id != saved.environment.id)
            .map(|environment| {
                let to = environment.clone();
                pill(environment, palette)
                    .id(("move-to", u64::try_from(environment.id).unwrap_or_default()))
                    .cursor_pointer()
                    .hover(|s| s.border_color(rgb(palette.strong)))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        // Each press moves to its own copy.
                        view.choose(to.clone(), window, cx);
                    }))
            });
        div()
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(div().small().child(format!(
                "This connection to {} is {}. Put it in",
                saved.group.name, saved.environment.name
            )))
            .child(div().flex().flex_wrap().gap(px(S1)).children(pills))
            .children(crate::ai_switch::on(Some(saved.id), cx).then(|| {
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child("Into production, the assistant drops to suggest only.")
            }))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .child(back("arrived-move-cancel", palette, cx)),
            )
            .into_any_element()
    }

    fn confirming(
        &self,
        saved: &SavedConnection,
        to: &Environment,
        field: &Entity<TextField>,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(div().small().child(format!(
                "Type {} to say it isn't {} any more, and move it to {}.",
                self.database, saved.environment.name, to.name
            )))
            // Entity handles are cheap references.
            .child(field.clone())
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(S1))
                    .child(back("arrived-confirm-cancel", palette, cx))
                    .child(
                        Button::new("arrived-confirm", format!("Move to {}", to.name))
                            .kind(Kind::Primary)
                            .small()
                            .disabled(!self.confirmed(cx))
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| view.confirm(cx))),
                    ),
            )
            .into_any_element()
    }
}

impl Render for ArrivedView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        // Entity handles are cheap references.
        let meaning = self.meaning.as_ref().map(|(meaning, _)| meaning.clone());
        let (telling, asking, word) = meaning.as_ref().map_or((None, None, None), |meaning| {
            let meaning = meaning.read(cx);
            (
                meaning.telling(cx).cloned(),
                meaning.asking().cloned(),
                meaning.word(),
            )
        });
        let page = div()
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(rgb(palette.page))
            .text_color(rgb(palette.work_text));
        if self.stage(cx).is_whole() {
            return page.children(meaning);
        }
        page.child(
            div()
                .id("arrived")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(PAGE))
                .py(px(S4))
                .flex()
                .flex_col()
                .gap(px(S3))
                .child(self.header(palette, cx))
                .children(meaning)
                .children(self.body(palette, cx)),
        )
        .children(telling)
        .children(self.toast(palette, cx))
        .children(asking)
        .children(word)
        // Entity handles are cheap references.
        .children(self.import.as_ref().map(|(dialog, _)| dialog.clone()))
    }
}

/// The setting that says the offer to describe a database was declined.
fn declined(key: &(Box<str>, Box<str>)) -> String {
    format!("offer.describe.declined:{}/{}", key.0, key.1)
}

/// The figures' columns: "1.9 M", "1.1 GB".
const FIGURE: f32 = 70.;
/// How long the note of what was saved stays, when it isn't put away.
const READ: std::time::Duration = std::time::Duration::from_secs(10);
/// Tables named over the schemas, where there are far too many to list.
const BUSIEST: usize = 8;

/// A schema's column beside the table's name.
const SCHEMA: f32 = 96.;
/// "1,240 of 2,400 tables".
const HELD: f32 = 150.;

/// Cancel: back to what it was saved as.
fn back(id: &'static str, palette: &Palette, cx: &Context<ArrivedView>) -> impl IntoElement {
    Button::new(id, "Cancel")
        .kind(Kind::Quiet)
        .small()
        .render(palette)
        .on_click(cx.listener(|view, _, _, cx| {
            view.say_saved(cx);
        }))
}

/// An environment as a pill: its colour and its name.
fn pill(environment: &Environment, palette: &Palette) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(TIGHT))
        .px(px(S2))
        .h(px(22.))
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.work))
        .caption()
        .child(dot(palette.hue(environment.hue), 6.))
        .child(SharedString::from(environment.name.to_string()))
}

fn card(palette: &Palette) -> Div {
    div()
        .flex_none()
        .flex()
        .flex_col()
        .rounded(px(RADIUS_LARGE))
        .overflow_hidden()
        .border_1()
        .border_color(rgb(palette.line))
        .bg(rgb(palette.work))
}

fn muted(text: &str, palette: &Palette) -> Div {
    div()
        .body()
        .text_color(rgb(palette.muted))
        .child(SharedString::from(text.to_owned()))
}

/// Something the page has to say, with what to press beside it.
fn band(which: Icon, title: &str, said: &'static str, palette: &Palette) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(S3))
        .py(px(S3))
        .pl(px(S4))
        .pr(px(S3))
        .rounded(px(RADIUS_LARGE))
        .border_1()
        .border_color(rgb(palette.chip))
        .bg(rgb(palette.dock))
        .child(icon(which, 20., palette.accent))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .body()
                        .semibold()
                        .child(SharedString::from(title.to_owned())),
                )
                .child(div().body().text_color(rgb(palette.muted)).child(said)),
        )
}

fn figure(text: String) -> Div {
    div()
        .w(px(FIGURE))
        .flex_none()
        .text_right()
        .tabular()
        .child(text)
}

fn list_head(title: &'static str, (rows, sizes): (bool, bool), palette: &Palette) -> Div {
    div()
        .h(px(CARD_HEAD))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(S4))
        .px(px(S4))
        .small()
        .text_color(rgb(palette.muted))
        .child(div().flex_1().child(title))
        .children(rows.then(|| figure("Rows, about".to_owned())))
        .children(sizes.then(|| figure("Size".to_owned())))
}

fn list_row(id: (&'static str, usize), palette: &Palette) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .h(px(CARD_ROW))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(S4))
        .px(px(S4))
        .border_t_1()
        .border_color(rgb(palette.line))
        .body()
}

/// Tables with how much each is used (or, before any read was counted,
/// how big it is) as a bar, and `more` said to be in the list beside.
fn table_list(
    title: &'static str,
    tables: &[&Listed],
    more: u64,
    arrival: &Arrival,
    palette: &Palette,
    cx: &Context<ArrivedView>,
) -> AnyElement {
    // In line with the schemas, when they are said under it.
    let beside = if arrival.by_schema().is_some() {
        HELD
    } else {
        SCHEMA
    };
    // The one schema of an engine without any says nothing.
    let only = Dialect::MySql.home_schema();
    let in_one = arrival.listed.iter().all(|table| &*table.schema == only);
    let sized = arrival.is_sized();
    let measure = |table: &Listed| {
        if arrival.by_use() {
            table.reads
        } else if sized {
            table.bytes
        } else {
            table.rows.unwrap_or_default()
        }
    };
    let most = arrival
        .listed
        .iter()
        .map(measure)
        .max()
        .unwrap_or_default()
        .max(1);
    card(palette)
        .child(list_head(title, (true, sized), palette))
        .children(tables.iter().enumerate().map(|(i, table)| {
            let share = units::fraction(measure(table), most);
            let first = i == 0 && table.readable;
            let row = list_row(
                (if table.readable { "table" } else { "closed" }, i),
                palette,
            )
            .child(icon(
                if table.readable {
                    Icon::Table
                } else {
                    Icon::Lock
                },
                ICON,
                palette.muted,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .mono()
                    .child(SharedString::from(table.name.to_string())),
            )
            .children((!in_one).then(|| {
                div()
                    .w(px(beside))
                    .flex_none()
                    .truncate()
                    .text_color(rgb(palette.muted))
                    .child(SharedString::from(table.schema.to_string()))
            }))
            .child(bar(share, table.readable, first, palette))
            .child(figure(
                table.rows.map_or_else(|| "–".to_owned(), units::compact),
            ))
            .children(sized.then(|| figure(units::bytes(table.bytes))));
            if table.readable {
                // The event's own copies of the name.
                let (schema, name) = (Box::clone(&table.schema), Box::clone(&table.name));
                row.debug_selector(move || format!("page-table-{i}"))
                    .cursor_pointer()
                    .hover(|row| row.bg(rgb(palette.hover)))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(ArrivedEvent::OpenTable {
                            schema: Box::clone(&schema),
                            name: Box::clone(&name),
                        });
                    }))
            } else {
                row.text_color(rgb(palette.muted))
            }
        }))
        .children((more > 0).then(|| and_more(more, palette)))
        .into_any_element()
}

/// How much something is used, beside the most used.
fn bar(share: f32, readable: bool, first: bool, palette: &Palette) -> Div {
    div().flex_1().min_w_0().child(
        div()
            .h(px(7.))
            .min_w(px(2.))
            .rounded_r(px(RADIUS_SMALL))
            .bg(rgb(match (readable, first) {
                (false, _) => palette.border,
                (true, true) => palette.accent,
                (true, false) => palette.bar,
            }))
            .w(gpui::relative(share)),
    )
}

fn and_more(more: u64, palette: &Palette) -> Div {
    div()
        .px(px(S4))
        .py(px(S2))
        .border_t_1()
        .border_color(rgb(palette.line))
        .small()
        .text_color(rgb(palette.muted))
        .child(format!("and {} more, in the list", units::grouped(more)))
}

/// "412 tables", or "40 of 412 tables" where the login may not open all.
fn tables_held(schema: &Held) -> String {
    let all = units::count(schema.tables, "table", "tables");
    if schema.readable < schema.tables {
        format!("{} of {all}", units::grouped(schema.readable))
    } else {
        all
    }
}

/// The schemas, each leading to its tables in the list beside.
fn schema_list(
    schemas: &[Held],
    more: u64,
    palette: &Palette,
    cx: &Context<ArrivedView>,
) -> AnyElement {
    let by_use = schemas.iter().any(|schema| schema.reads > 0);
    // An engine that keeps no size of each table is told by its rows.
    let sized = schemas.iter().any(|schema| schema.bytes > 0);
    let measure = |schema: &Held| {
        if by_use {
            schema.reads
        } else if sized {
            schema.bytes
        } else {
            schema.rows.unwrap_or_default()
        }
    };
    let most = schemas.iter().map(measure).max().unwrap_or(1).max(1);
    card(palette)
        .child(list_head("By schema", (true, sized), palette))
        .children(schemas.iter().enumerate().map(|(i, schema)| {
            let open = schema.readable > 0;
            let row = list_row(("schema", i), palette)
                .child(icon(
                    if open { Icon::Folder } else { Icon::Lock },
                    ICON,
                    palette.muted,
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .mono()
                        .child(SharedString::from(schema.name.to_string())),
                )
                .child(
                    div()
                        .w(px(HELD))
                        .flex_none()
                        .truncate()
                        .tabular()
                        .text_color(rgb(palette.muted))
                        .child(tables_held(schema)),
                )
                .child(bar(
                    units::fraction(measure(schema), most),
                    open,
                    i == 0,
                    palette,
                ))
                .child(figure(
                    schema.rows.map_or_else(|| "–".to_owned(), units::compact),
                ))
                .children(sized.then(|| figure(units::bytes(schema.bytes))));
            if open {
                // The event's own copy of the name.
                let name = Box::clone(&schema.name);
                row.debug_selector(move || format!("page-schema-{i}"))
                    .cursor_pointer()
                    .hover(|row| row.bg(rgb(palette.hover)))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(ArrivedEvent::ShowSchema(Box::clone(&name)));
                    }))
            } else {
                // The list beside doesn't have one the login may not use.
                row.text_color(rgb(palette.muted))
            }
        }))
        .children((more > 0).then(|| and_more(more, palette)))
        .into_any_element()
}

/// The word the environment was guessed from: the part of the host, or
/// the database's name, that says what it is ("db-stg", "localhost").
fn guessed_from(host: &str, database: &str) -> Option<String> {
    told_by(host)
        .split('.')
        .chain(std::iter::once(database))
        .find(|word| Protection::guess(word, "").is_some())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::arrival::Held;

    use super::{declined, guessed_from, tables_held};

    #[test]
    fn a_schema_says_how_many_of_its_tables_the_login_may_open() {
        let held = |tables, readable| Held {
            name: "sales".into(),
            tables,
            readable,
            rows: None,
            bytes: 0,
            reads: 0,
        };
        assert_eq!(tables_held(&held(1, 1)), "1 table");
        assert_eq!(tables_held(&held(2400, 1240)), "1,240 of 2,400 tables");
        assert_eq!(tables_held(&held(3, 0)), "0 of 3 tables");
    }

    #[test]
    fn the_environment_is_said_to_be_guessed_from_the_word_that_says_it() {
        assert_eq!(
            guessed_from("db-stg.internal", "orders").as_deref(),
            Some("db-stg")
        );
        assert_eq!(
            guessed_from("localhost", "orders").as_deref(),
            Some("localhost")
        );
        assert_eq!(
            guessed_from("10.0.0.4", "orders_prod").as_deref(),
            Some("orders_prod")
        );
        assert_eq!(guessed_from("db.internal", "orders"), None);
    }

    #[test]
    fn declining_the_offer_is_kept_for_that_database_alone() {
        let saved = ("database:4".into(), Box::default());
        let unsaved = ("dev".into(), "orders".into());
        assert_ne!(declined(&saved), declined(&unsaved));
        assert_eq!(declined(&unsaved), "offer.describe.declined:dev/orders");
    }
}
