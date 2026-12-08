//! The window's regions, as the design's F1 board lays them out: title bar,
//! sidebar, tabs over the work surface, the assistant dock on the right, and
//! the status bar. Each region is a placeholder until its screen lands.

use std::sync::Arc;

use gpui::{
    AnyElement, Context, Entity, FocusHandle, Focusable, IntoElement, ParentElement, Render,
    SharedString, Styled, Subscription, Task, Window, div, prelude::*, px, rgb,
};
use sequelizer_context::{Catalog, Column, Name, Reference, Table};
use sequelizer_engine::{Engine, Environment, Version};
use sequelizer_pg::Tls;
use sequelizer_store::SavedConnection;

use crate::connections::{ConnectionForm, FormEvent};
use crate::db::{self, Connection, Password, Target};
use crate::editor::{EditorEvent, Source, SqlEditor};
use crate::grid::{ResultEvent, ResultGrid};
use crate::io::Io;
use crate::local::Local;

use crate::{Cancel, CloseWindow};

use crate::theme::{Appearance, Palette};

const TITLE_BAR_HEIGHT: f32 = 38.0;
const SIDEBAR_WIDTH: f32 = 260.0;
const DOCK_WIDTH: f32 = 340.0;
const STATUS_HEIGHT: f32 = 24.0;
const TABS_HEIGHT: f32 = 34.0;

/// The root view. Its state is the appearance and where keyboard focus sits;
/// everything it draws is derived from those on each frame.
pub struct Shell {
    appearance: Appearance,
    focus: FocusHandle,
    editor: Entity<SqlEditor>,
    results: Entity<ResultGrid>,
    link: Link,
    /// The statement running now and where it starts in the editor, so a
    /// finished run can be recorded and its error shown in place.
    running: Option<(Box<str>, usize)>,
    /// Saved connections, most recently used first.
    saved: Vec<SavedConnection>,
    /// The connection screen, while it is open in the work area.
    form: Option<Form>,
    _run: Subscription,
    _finished: Subscription,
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
}

impl std::fmt::Debug for Shell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shell")
            .field("appearance", &self.appearance)
            .finish_non_exhaustive()
    }
}

/// `SEQUELIZER_DEV_PG=host:port:user:database[:tls]`: a connection to work
/// against until the connections screen lands. `tls` is `off`, `require`
/// or `verify` (the default). The password is the Keychain's, under the
/// account `dev`; `SEQUELIZER_DEV_PASSWORD` overrides it for one run.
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
    /// A shell in the default appearance, holding focus so window-level
    /// shortcuts such as cmd-w reach it.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let editor = cx.new(|cx| {
            let mut editor = SqlEditor::new(SAMPLE_SQL, cx);
            editor.set_source(sample_source(), cx);
            editor
        });
        // Typing goes to the editor; window shortcuts still reach the shell,
        // which is its parent.
        editor.read(cx).focus_handle(cx).focus(window);
        let results = cx.new(|cx| ResultGrid::new(cx));
        let run = cx.subscribe(
            &editor,
            |shell, editor, event: &EditorEvent, cx| match event {
                EditorEvent::Run(range) => shell.run(&editor, range.clone(), cx),
            },
        );
        let finished = cx.subscribe(&results, |shell, _, event: &ResultEvent, cx| match event {
            ResultEvent::Finished { took, rows, error } => {
                shell.finished(*took, *rows, error.as_ref(), cx);
            }
        });
        let link = dev_target().map_or(Link::None, |(target, password)| {
            let label = format!(
                "{}@{}:{}/{}",
                target.user, target.host, target.port, target.database
            );
            Self::connect(target, password, label.into(), None, cx)
        });
        // The saved list arrives from the store's thread; until then the
        // sidebar is empty. Detached on purpose: it ends by itself.
        let loading = cx.global::<Local>().ask(|store| store.connections());
        cx.spawn(async move |shell, cx| {
            if let Some(Ok(saved)) = loading.await {
                shell
                    .update(cx, |shell, cx| {
                        shell.saved = saved;
                        cx.notify();
                    })
                    .ok();
            }
        })
        .detach();
        Self {
            appearance: Appearance::default(),
            focus,
            editor,
            results,
            link,
            running: None,
            saved: Vec::new(),
            form: None,
            _run: run,
            _finished: finished,
        }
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
                self.load_catalog(connection, cx);
                self.link = Link::Open {
                    label: saved.name.clone(),
                    saved: Some(saved.id),
                    // A handle on the connection's task, not a new connection.
                    connection: connection.clone(),
                };
            }
            FormEvent::Forgotten(id) => {
                self.saved.retain(|s| s.id != *id);
                if self.link.saved() == Some(*id) {
                    self.link = Link::None;
                }
            }
        }
        self.form = None;
        self.editor.read(cx).focus_handle(cx).focus(window);
        cx.notify();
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
                shell.link = match opened {
                    Ok(connection) => {
                        shell.load_catalog(&connection, cx);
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
                // SEQUELIZER_DEV_RUN: a statement put in the editor and run
                // at once, the way Cmd-Enter would, for the grid bench and
                // for trying results without typing.
                if let (Link::Open { .. }, Ok(sql)) =
                    (&shell.link, std::env::var("SEQUELIZER_DEV_RUN"))
                {
                    shell.editor.update(cx, |editor, cx| {
                        editor.replace_all(&sql, cx);
                        editor.run_statement(cx);
                    });
                }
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

    /// Completion moves from the sample to the real catalog once it is read.
    fn load_catalog(&self, connection: &Connection, cx: &Context<Self>) {
        let dialect = connection.capabilities().dialect;
        let reading = connection.catalog();
        let editor = self.editor.downgrade();
        cx.spawn(async move |_, cx| {
            // Without the catalog, completion keeps the sample; nothing else waits on it.
            let Ok(catalog) = reading.await else { return };
            editor
                .update(cx, |editor, cx| {
                    editor.set_source(
                        Source {
                            dialect,
                            catalog: Arc::new(catalog),
                            search_path: vec!["public".into()],
                        },
                        cx,
                    );
                })
                .ok();
        })
        .detach();
    }

    fn run(
        &mut self,
        editor: &Entity<SqlEditor>,
        range: std::ops::Range<usize>,
        cx: &mut Context<Self>,
    ) {
        let Link::Open { connection, .. } = &self.link else {
            return;
        };
        // Copied: the editor's text is borrowed from `cx`, which running
        // needs, and the history entry keeps the statement as it ran.
        let sql: Box<str> = editor.read(cx).slice(range.clone()).into();
        self.results
            .update(cx, |results, cx| results.run(connection, &sql, cx));
        self.running = Some((sql, range.start));
    }

    /// Records the run in history and shows an error where it was found.
    fn finished(
        &mut self,
        took: std::time::Duration,
        rows: Option<u64>,
        error: Option<&(Box<str>, Option<usize>)>,
        cx: &mut Context<Self>,
    ) {
        let Some((sql, offset)) = self.running.take() else {
            return;
        };
        if let Some(at) = error.and_then(|(_, at)| *at) {
            self.editor
                .update(cx, |editor, cx| editor.mark_error(offset + at, cx));
        }
        let Link::Open {
            label, connection, ..
        } = &self.link
        else {
            return;
        };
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
    }

    fn status(&self) -> String {
        match &self.link {
            Link::None => "Not connected · completion uses a sample catalog".into(),
            Link::Connecting { label, .. } => format!("Connecting to {label}…"),
            Link::Open {
                label, connection, ..
            } => format!(
                "Connected · {label} · {}",
                connection.capabilities().dialect.display_name()
            ),
            Link::Failed { label, message, .. } => {
                format!("Could not connect to {label}: {message}")
            }
        }
    }
}

impl Render for Shell {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        let toggle = div()
            .id("theme-toggle")
            .px_2()
            .py_0p5()
            .rounded_md()
            .bg(rgb(palette.chip))
            .text_color(rgb(palette.chip_text))
            .cursor_pointer()
            .child(self.appearance.switch_label())
            .on_click(cx.listener(|shell, _event, _window, cx| {
                shell.appearance = shell.appearance.toggled();
                let appearance = shell.appearance;
                shell
                    .editor
                    .update(cx, |e, cx| e.set_appearance(appearance, cx));
                shell
                    .results
                    .update(cx, |r, cx| r.set_appearance(appearance, cx));
                if let Some(form) = &shell.form {
                    form.view
                        .update(cx, |f, cx| f.set_appearance(appearance, cx));
                }
                cx.notify();
            }));

        div()
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &CloseWindow, window, _| window.remove_window()))
            .on_action(cx.listener(|shell, _: &Cancel, _, cx| {
                if let Link::Open { connection, .. } = &shell.link {
                    shell.results.read(cx).cancel(connection, cx);
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .text_sm()
            .child(title_bar(palette, toggle))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.sidebar(palette, cx))
                    .child(match &self.form {
                        // The connection screen takes the work area while open.
                        Some(form) => div()
                            .flex_1()
                            .min_w_0()
                            .child(form.view.clone())
                            .into_any_element(),
                        None => work_area(
                            palette,
                            self.editor.clone().into_any_element(),
                            self.results.clone().into_any_element(),
                        )
                        .into_any_element(),
                    })
                    .child(dock(palette)),
            )
            .child(status_bar(palette, self.status()))
    }
}

impl Shell {
    /// One saved connection in the sidebar: click to open, Edit to change.
    fn connection_row(
        saved: &SavedConnection,
        here: bool,
        failed: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let id = saved.id;
        let edge = if saved.environment == Environment::Production {
            palette.code.error
        } else {
            palette.tree
        };
        let detail = if here && failed {
            "Couldn’t connect · see the status bar".to_owned()
        } else {
            format!("{}@{} / {}", saved.user, saved.host, saved.database)
        };
        div()
            .id(("connection", u64::try_from(id).unwrap_or_default()))
            .flex()
            .items_center()
            .gap_2()
            .pl_2()
            .pr_1()
            .py_1()
            .rounded(px(6.))
            .border_l_2()
            .border_color(rgb(edge))
            .when(here, |d| d.bg(rgb(palette.chip)))
            .cursor_pointer()
            .on_click(cx.listener(move |shell, _, _, cx| shell.open_saved(id, cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .child(SharedString::from(saved.name.to_string())),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(rgb(if here && failed {
                                palette.code.error
                            } else {
                                palette.muted
                            }))
                            .child(detail),
                    ),
            )
            .child(
                div()
                    .id(("edit", u64::try_from(id).unwrap_or_default()))
                    .px_1()
                    .text_xs()
                    .text_color(rgb(palette.muted))
                    .cursor_pointer()
                    .child("Edit")
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        cx.stop_propagation();
                        shell.open_form(Some(id), window, cx);
                    })),
            )
    }

    /// Saved connections, the open one marked, production ones with a red
    /// edge as the design asks.
    fn sidebar(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let active = self.link.saved();
        let failed = matches!(self.link, Link::Failed { .. });
        let rows = self.saved.iter().map(|saved| {
            Self::connection_row(saved, active == Some(saved.id), failed, palette, cx)
        });
        let empty = self.saved.is_empty().then(|| {
            div()
                .text_xs()
                .text_color(rgb(palette.muted))
                .child("No saved connections yet.")
        });
        div()
            .w(px(SIDEBAR_WIDTH))
            .h_full()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .bg(rgb(palette.tree))
            .border_r_1()
            .border_color(rgb(palette.border))
            .text_color(rgb(palette.tree_text))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Connections"),
                    )
                    .child(
                        div()
                            .id("new-connection")
                            .px_2()
                            .rounded(px(6.))
                            .text_color(rgb(palette.chip_text))
                            .bg(rgb(palette.chip))
                            .cursor_pointer()
                            .child("+ New")
                            .on_click(cx.listener(|shell, _, window, cx| {
                                shell.open_form(None, window, cx);
                            })),
                    ),
            )
            .children(empty)
            .children(rows)
    }
}

fn title_bar(palette: &Palette, toggle: impl IntoElement) -> impl IntoElement {
    div()
        .h(px(TITLE_BAR_HEIGHT))
        .flex()
        .items_center()
        .justify_between()
        // Room for the traffic lights, which the system draws.
        .pl(px(80.0))
        .pr_3()
        .bg(rgb(palette.title_bar))
        .border_b_1()
        .border_color(rgb(palette.border))
        .text_color(rgb(palette.title_text))
        .child("Sequelizer")
        .child(toggle)
}

fn work_area(palette: &Palette, editor: AnyElement, results: AnyElement) -> impl IntoElement {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(
            div()
                .h(px(TABS_HEIGHT))
                .bg(rgb(palette.tabs))
                .border_b_1()
                .border_color(rgb(palette.border)),
        )
        .child(div().flex_1().min_h_0().bg(rgb(palette.work)).child(editor))
        .child(
            div()
                .flex_1()
                .min_h_0()
                .border_t_1()
                .border_color(rgb(palette.border))
                .child(results),
        )
}

fn dock(palette: &Palette) -> impl IntoElement {
    div()
        .w(px(DOCK_WIDTH))
        .h_full()
        .p_3()
        .bg(rgb(palette.dock))
        .border_l_1()
        .border_color(rgb(palette.border))
        .text_color(rgb(palette.dock_text))
        .child("Assistant")
}

fn status_bar(palette: &Palette, status: String) -> impl IntoElement {
    div()
        .h(px(STATUS_HEIGHT))
        .px_3()
        .flex()
        .items_center()
        .bg(rgb(palette.status))
        .border_t_1()
        .border_color(rgb(palette.border))
        .text_xs()
        .text_color(rgb(palette.status_text))
        .child(status)
}

/// What the editor opens with until a connection is open.
const SAMPLE_SQL: &str = "-- A scratch editor. Cmd-enter runs the statement under the cursor\n\
-- (once a connection is open); ctrl-space shows completions.\n\
SELECT o.id, o.total, c.email\n\
FROM public.orders o\n\
JOIN public.customers c ON c.id = o.customer_id\n\
WHERE o.created_at > now() - interval '7 days'\n\
ORDER BY o.total DESC\n\
LIMIT 50;\n";

/// What the editor writes for until a connection is open: a sample
/// PostgreSQL 17 database. A real connection hands over its own
/// `Capabilities`, catalog and search path in the same shape.
fn sample_source() -> Source {
    Source {
        dialect: Engine::Postgres.capabilities(Version::new(17, 0)).dialect,
        catalog: Arc::new(sample_catalog()),
        search_path: vec!["public".into()],
    }
}

/// A small shop schema so completion has something to offer before any
/// connection exists. Labelled as a sample in the status bar.
fn sample_catalog() -> Catalog {
    let id = || Column::new("id", "bigint");
    Catalog::new(vec![
        Table::new(
            Name::new("public", "orders"),
            vec![
                id(),
                Column::new("customer_id", "bigint"),
                Column::new("status", "text"),
                Column::new("total", "numeric(12,2)").with_comment("in cents"),
                Column::new("created_at", "timestamptz"),
            ],
        )
        .with_rows(48_200_000)
        .with_references(vec![Reference::new(
            &["customer_id"],
            Name::new("public", "customers"),
            &["id"],
        )])
        .with_uses(40),
        Table::new(
            Name::new("public", "customers"),
            vec![
                id(),
                Column::new("email", "text"),
                Column::new("region", "text"),
            ],
        )
        .with_rows(1_200_000)
        .with_uses(25),
        Table::new(
            Name::new("public", "order_items"),
            vec![
                id(),
                Column::new("order_id", "bigint"),
                Column::new("sku", "text"),
                Column::new("quantity", "integer"),
            ],
        )
        .with_rows(130_000_000)
        .with_references(vec![Reference::new(
            &["order_id"],
            Name::new("public", "orders"),
            &["id"],
        )]),
        Table::new(
            Name::new("billing", "payments"),
            vec![
                id(),
                Column::new("order_id", "bigint"),
                Column::new("amount", "numeric"),
            ],
        )
        .with_comment("Revenue: one row per captured payment")
        .with_references(vec![Reference::new(
            &["order_id"],
            Name::new("public", "orders"),
            &["id"],
        )]),
    ])
}
