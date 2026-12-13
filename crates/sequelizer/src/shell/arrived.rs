//! The database at first sight (the Arriving boards' R6): the page a
//! window opens on once a database is connected from Home. Its size, its
//! largest and busiest tables and its schemas, from one read of the
//! catalog and the activity statistics (no row is read); what to do
//! next; and, for a connection just saved, what it was saved as, renamed
//! or moved to another environment in place.

use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    AnyElement, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    ParentElement, Render, SharedString, Styled, Subscription, Task, Window, div, prelude::*, px,
    rgb,
};
use sequelizer_engine::arrival::{Arrival, Ranked, SchemaTables};
use sequelizer_engine::{AiAccess, Protection};
use sequelizer_store::{Environment, SavedConnection};

use crate::assets::Icon;
use crate::db::Connection;
use crate::field::{FieldEvent, TextField};
use crate::local::Local;
use crate::theme::size::{RADIUS, RADIUS_LARGE, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind, caption, dot, icon, keys_chip, popover_shadow};
use crate::units;

/// What the page asks the workspace to do.
pub(super) enum ArrivedEvent {
    /// Ask a question: the assistant.
    Ask,
    /// A table pressed: its tab, on what is known about it.
    OpenTable { schema: Box<str>, name: Box<str> },
    /// Browse: a table's tab, on its rows.
    Browse { schema: Box<str>, name: Box<str> },
    /// The saved connection was renamed or moved: the window's copy.
    Changed(Box<SavedConnection>),
}

/// What the page is opened with.
pub(super) struct Opened {
    pub database: Box<str>,
    /// "PostgreSQL 16.4".
    pub server: String,
    pub host: Box<str>,
    pub environment: Option<Environment>,
    /// The saved connection, and whether it was saved just now.
    pub saved: Option<(SavedConnection, bool)>,
    pub appearance: Appearance,
}

enum Read {
    Reading { _task: Task<()> },
    Ready { arrival: Arrival, at: SystemTime },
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
    appearance: Appearance,
    focus: FocusHandle,
    database: SharedString,
    server: SharedString,
    host: SharedString,
    environment: Option<Environment>,
    saved: Option<SavedConnection>,
    read: Read,
    toast: Toast,
}

impl EventEmitter<ArrivedEvent> for ArrivedView {}

impl Focusable for ArrivedView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ArrivedView {
    pub(super) fn new(opened: Opened, cx: &Context<Self>) -> Self {
        let (saved, new) = opened
            .saved
            .map_or((None, false), |(saved, new)| (Some(saved), new));
        Self {
            appearance: opened.appearance,
            focus: cx.focus_handle(),
            database: SharedString::from(opened.database.into_string()),
            server: SharedString::from(opened.server),
            host: SharedString::from(opened.host.into_string()),
            environment: opened.environment,
            saved,
            read: Read::Failed(SharedString::default()),
            toast: if new { Toast::Shown } else { Toast::Hidden },
        }
    }

    pub(super) fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        match &self.toast {
            Toast::Renaming { field, .. } | Toast::Confirming { field, .. } => {
                field.update(cx, |field, cx| field.set_appearance(appearance, cx));
            }
            Toast::Hidden | Toast::Shown | Toast::Choosing(_) | Toast::Failed(_) => {}
        }
        cx.notify();
    }

    /// Reads the database at first sight: one round trip.
    pub(super) fn load(&mut self, connection: &Connection, cx: &mut Context<Self>) {
        let reading = connection.arrival();
        let task = cx.spawn(async move |view, cx| {
            let read = reading.await;
            view.update(cx, |view, cx| {
                view.read = match read {
                    Ok(arrival) => Read::Ready {
                        arrival,
                        at: SystemTime::now(),
                    },
                    Err(error) => Read::Failed(error.to_string().into()),
                };
                // SEQUELIZER_DEV_TOAST=move presses Change environment,
                // for screenshots. For development, never in normal use.
                if std::env::var("SEQUELIZER_DEV_TOAST").is_ok_and(|t| t.starts_with("move")) {
                    Self::start_choosing(cx);
                }
                cx.notify();
            })
            .ok();
        });
        self.read = Read::Reading { _task: task };
        cx.notify();
    }

    /// The largest table, which Browse and Teach name.
    fn largest(&self) -> Option<&Ranked> {
        match &self.read {
            Read::Ready { arrival, .. } => arrival.largest.first(),
            Read::Reading { .. } | Read::Failed(_) => None,
        }
    }

    // ---- The toast's changes ----

    fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(saved) = &self.saved else {
            return;
        };
        let appearance = self.appearance;
        let name = saved.group.name.to_string();
        let field = cx.new(|cx| {
            let mut field = TextField::new(&name, cx).mono();
            field.set_appearance(appearance, cx);
            field
        });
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
            self.toast = Toast::Shown;
            cx.notify();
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
                        view.toast = Toast::Shown;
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
                let pressed = std::env::var("SEQUELIZER_DEV_TOAST")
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
        let appearance = self.appearance;
        let field = cx.new(|cx| {
            let mut field = TextField::new("", cx).mono();
            field.set_appearance(appearance, cx);
            field
        });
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
            // The page's copy marks it; the saved connection's is the window's.
            self.environment = Some(to.clone());
            saved.environment = to;
            saved.ai_access = access;
        }
        self.toast = Toast::Shown;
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

    fn header(&self, palette: &Palette) -> impl IntoElement {
        let about = match &self.read {
            Read::Ready { arrival, .. } => [
                Some(self.server.to_string()),
                Some(self.host.to_string()),
                Some(format!(
                    "{} in {}",
                    units::count(arrival.tables, "table", "tables"),
                    units::count(arrival.schemas, "schema", "schemas")
                )),
                Some(units::bytes(arrival.bytes)),
                Some("read just now, one query".to_owned()),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · "),
            Read::Reading { .. } => format!("{} · {} · reading…", self.server, self.host),
            Read::Failed(_) => format!("{} · {}", self.server, self.host),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S1))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().mono_headline().child(self.database.clone()))
                    .children(self.environment.as_ref().map(|e| pill(e, palette))),
            )
            .child(
                div()
                    .body()
                    .tabular()
                    .text_color(rgb(palette.muted))
                    .child(about),
            )
            .child(
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child("Opened in a window of its own. Home stays in its window (⇧⌘H); the next database opens another."),
            )
    }

    fn cards(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let (arrival, at) = match &self.read {
            Read::Ready { arrival, at } => (arrival, *at),
            Read::Reading { .. } => {
                return note(palette, "Reading the catalog and the statistics…").into_any_element();
            }
            Read::Failed(why) => {
                return note(
                    palette,
                    &format!("Couldn't read the database's sizes: {why}"),
                )
                .into_any_element();
            }
        };
        let since = arrival.stats_since.map_or_else(
            || "Busiest · reads so far".to_owned(),
            |since| format!("Busiest · reads since {}", day(since, at)),
        );
        div()
            .flex()
            .gap(px(14.))
            .child(
                card(palette)
                    .flex_1()
                    .child(caption("Largest tables", palette))
                    .children(Self::largest_rows(arrival, palette, cx))
                    .when(arrival.largest.is_empty(), |d| {
                        d.child(muted("No tables yet.", palette))
                    }),
            )
            .child(
                card(palette)
                    .flex_1()
                    .child(caption(&since, palette))
                    .children(arrival.busiest.iter().enumerate().map(|(i, table)| {
                        table_row(("busiest", i), table, palette, cx)
                            .child(
                                div()
                                    .flex_none()
                                    .small()
                                    .tabular()
                                    .text_color(rgb(palette.muted))
                                    .child(match table.value {
                                        1 => "1 read".to_owned(),
                                        n => format!("{} reads", units::compact(n)),
                                    }),
                            )
                            .into_any_element()
                    }))
                    .when(arrival.busiest.is_empty(), |d| {
                        d.child(muted("No reads counted yet.", palette))
                    }),
            )
            .child(
                card(palette)
                    .flex_1()
                    .child(caption("Schemas", palette))
                    .children(
                        arrival
                            .by_schema
                            .iter()
                            .map(|schema| schema_row(schema, palette)),
                    ),
            )
            .into_any_element()
    }

    fn largest_rows(arrival: &Arrival, palette: &Palette, cx: &Context<Self>) -> Vec<AnyElement> {
        let most = arrival.largest.first().map_or(1, |t| t.value.max(1));
        arrival
            .largest
            .iter()
            .enumerate()
            .map(|(i, table)| {
                let share = units::fraction(table.value, most);
                table_row(("largest", i), table, palette, cx)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(S4))
                            .max_w(px(BAR))
                            .h(px(6.))
                            .rounded(px(3.))
                            .bg(rgb(palette.chip))
                            .child(
                                div()
                                    .h_full()
                                    .rounded(px(3.))
                                    .bg(rgb(palette.accent))
                                    .w(gpui::relative(share)),
                            ),
                    )
                    .child(
                        div()
                            .w(px(62.))
                            .flex_none()
                            .text_right()
                            .small()
                            .tabular()
                            .text_color(rgb(palette.muted))
                            .child(units::bytes(table.value)),
                    )
                    .into_any_element()
            })
            .collect()
    }

    fn next_steps(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let largest = self.largest();
        let step = |id: &'static str,
                    mark: Icon,
                    title: String,
                    said: &'static str,
                    keys: Option<&'static str>| {
            div()
                .id(id)
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(S3))
                .px(px(S4))
                .py(px(14.))
                .rounded(px(RADIUS_LARGE))
                .border_1()
                .border_color(rgb(palette.border))
                .bg(rgb(palette.work))
                .cursor_pointer()
                .hover(|s| s.border_color(rgb(palette.strong)))
                .child(
                    div()
                        .size(px(30.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(RADIUS))
                        .bg(rgb(palette.chip))
                        .child(icon(mark, 16., palette.accent)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(div().body().semibold().child(title))
                        .child(div().small().text_color(rgb(palette.muted)).child(said)),
                )
                .children(keys.map(|keys| keys_chip(keys, palette, false)))
        };
        let ask = step(
            "arrived-ask",
            Icon::Sparkle,
            "Ask a question".to_owned(),
            "In words; it shows the SQL first",
            Some("⌘I"),
        )
        .on_click(cx.listener(|_, _, _, cx| cx.emit(ArrivedEvent::Ask)));
        let table_steps = largest.map(|table| {
            let (schema, name) = (Box::clone(&table.schema), Box::clone(&table.name));
            let (schema2, name2) = (Box::clone(&schema), Box::clone(&name));
            let shown = shown_name(&table.schema, &table.name);
            [
                step(
                    "arrived-browse",
                    Icon::Table,
                    format!("Browse {shown}"),
                    "Its largest table's rows",
                    None,
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(ArrivedEvent::Browse {
                        schema: Box::clone(&schema),
                        name: Box::clone(&name),
                    });
                }))
                .into_any_element(),
                step(
                    "arrived-teach",
                    Icon::Edit,
                    format!("Teach Sequelizer about {shown}"),
                    "What its rows and columns mean, on its Knowledge tab",
                    None,
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(ArrivedEvent::OpenTable {
                        schema: Box::clone(&schema2),
                        name: Box::clone(&name2),
                    });
                }))
                .into_any_element(),
            ]
        });
        div()
            .flex()
            .gap(px(14.))
            .child(ask)
            .children(table_steps.into_iter().flatten())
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
            .gap(px(10.))
            .child(
                div()
                    .size(px(20.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(10.))
                    .bg(rgb(palette.ok))
                    .child(icon(Icon::Check, 12., palette.work)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div().flex().gap(px(S1)).child("Saved as").child(
                            div().mono().semibold().truncate().child(format!(
                                "{} · {}",
                                saved.group.name, saved.environment.name
                            )),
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
            .child(
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child("Into production, the assistant drops to suggest only."),
            )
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
        let palette = self.appearance.palette();
        div()
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .bg(rgb(palette.tree))
            .text_color(rgb(palette.work_text))
            .child(
                div()
                    .id("arrived")
                    .size_full()
                    .overflow_y_scroll()
                    .px(px(32.))
                    .py(px(24.))
                    .flex()
                    .flex_col()
                    .gap(px(S4))
                    .child(self.header(palette))
                    .child(self.cards(palette, cx))
                    .child(self.next_steps(palette, cx))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(S1))
                            .small()
                            .text_color(rgb(palette.muted))
                            .child("The editor opens empty with")
                            .child(keys_chip("⌘T", palette, false))
                            .child("when you want it."),
                    ),
            )
            .children(self.toast(palette, cx))
    }
}

/// The largest tables' bars: long enough to compare, short enough to
/// leave the names their room in a narrow window.
const BAR: f32 = 96.;

/// The least room a table's name keeps: its bar gives way first.
const NAME: f32 = 72.;

/// Cancel: back to what it was saved as.
fn back(id: &'static str, palette: &Palette, cx: &Context<ArrivedView>) -> impl IntoElement {
    Button::new(id, "Cancel")
        .kind(Kind::Quiet)
        .small()
        .render(palette)
        .on_click(cx.listener(|view, _, _, cx| {
            view.toast = Toast::Shown;
            cx.notify();
        }))
}

/// An environment as a pill: its colour and its name.
fn pill(environment: &Environment, palette: &Palette) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(5.))
        .px(px(8.))
        .h(px(22.))
        .rounded(px(11.))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.work))
        .caption()
        .child(dot(palette.hue(environment.hue), 6.))
        .child(SharedString::from(environment.name.to_string()))
}

fn card(palette: &Palette) -> Div {
    div()
        .min_w_0()
        .px(px(S4))
        .py(px(14.))
        .flex()
        .flex_col()
        .gap(px(9.))
        .rounded(px(RADIUS_LARGE))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.work))
}

fn muted(text: &str, palette: &Palette) -> Div {
    div()
        .small()
        .text_color(rgb(palette.muted))
        .child(SharedString::from(text.to_owned()))
}

fn note(palette: &Palette, text: &str) -> Div {
    card(palette).child(muted(text, palette))
}

/// A table in a card: its name, pressed to open it.
fn table_row(
    id: (&'static str, usize),
    table: &Ranked,
    palette: &Palette,
    cx: &Context<ArrivedView>,
) -> gpui::Stateful<Div> {
    let (schema, name) = (Box::clone(&table.schema), Box::clone(&table.name));
    let shown = shown_name(&table.schema, &table.name);
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(10.))
        .small()
        .cursor_pointer()
        .child(
            div()
                .flex_1()
                .min_w(px(NAME))
                .truncate()
                .mono()
                .hover(|s| s.text_color(rgb(palette.accent)))
                .child(shown),
        )
        .on_click(cx.listener(move |_, _, _, cx| {
            cx.emit(ArrivedEvent::OpenTable {
                schema: Box::clone(&schema),
                name: Box::clone(&name),
            });
        }))
}

fn schema_row(schema: &SchemaTables, palette: &Palette) -> impl IntoElement {
    let holds = schema.comment.as_deref().map_or_else(
        || {
            let names = schema.largest.join(", ");
            if u64::try_from(schema.largest.len()).is_ok_and(|n| n < schema.tables) {
                format!("{names}…")
            } else {
                names
            }
        },
        str::to_owned,
    );
    div()
        .flex()
        .flex_col()
        .gap(px(1.))
        .small()
        .child(
            div()
                .flex()
                .gap(px(S2))
                .child(
                    div()
                        .mono()
                        .semibold()
                        .child(SharedString::from(schema.name.to_string())),
                )
                .child(div().text_color(rgb(palette.muted)).child(units::count(
                    schema.tables,
                    "table",
                    "tables",
                ))),
        )
        .child(
            div()
                .caption()
                .truncate()
                .text_color(rgb(palette.muted))
                .child(holds),
        )
}

/// A table as people say it: `orders` in `public`, else `billing.payments`.
fn shown_name(schema: &str, name: &str) -> String {
    if schema == "public" {
        name.to_owned()
    } else {
        format!("{schema}.{name}")
    }
}

/// The word the environment was guessed from: the part of the host, or
/// the database's name, that says what it is ("db-stg", "localhost").
fn guessed_from(host: &str, database: &str) -> Option<String> {
    host.split('.')
        .chain(std::iter::once(database))
        .find(|word| Protection::guess(word, "").is_some())
        .map(str::to_owned)
}

/// A day as "Dec 7", or "Dec 7, 2025" in another year than `now`'s.
fn day(at: SystemTime, now: SystemTime) -> String {
    let days = |t: SystemTime| {
        t.duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|d| i64::try_from(d.as_secs() / 86_400).ok())
            .unwrap_or_default()
    };
    let (year, month, day) = units::civil(days(at));
    let (this_year, _, _) = units::civil(days(now));
    let month = units::month_name(month);
    if year == this_year {
        format!("{month} {day}")
    } else {
        format!("{month} {day}, {year}")
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::{day, guessed_from, shown_name};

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
    fn tables_and_days_are_said_as_people_say_them() {
        assert_eq!(shown_name("public", "orders"), "orders");
        assert_eq!(shown_name("billing", "payments"), "billing.payments");
        let dec_7 = UNIX_EPOCH + Duration::from_hours(20_794 * 24); // 2026-12-07
        let now = dec_7 + Duration::from_hours(6 * 24);
        assert_eq!(day(dec_7, now), "Dec 7");
        let next_year = now + Duration::from_hours(365 * 24);
        assert_eq!(day(dec_7, next_year), "Dec 7, 2026");
    }
}
