//! One saved connection in Settings › General: what the AI may run on it,
//! what it may read (all its login can, or some schemas and tables), and
//! what the assistant may send. All start at the safe end or the widest
//! read. Going further on production waits for the database's name to be
//! typed; going back never asks. Every change lands in the audit log with
//! the person's login.

use gpui::{
    Context, Div, Entity, Focusable as _, ParentElement, SharedString, Styled, Subscription,
    Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::result::Limits;
use sequelizer_engine::{
    AiAccess, AiPrivacy, AiScope, Hue, Personal, SAMPLE_ROWS, Sharing, Surface,
};
use sequelizer_store::{Actor, Audit, ConnectionAi, Environment, SavedConnection, Scope};

use super::{Page, Settings, card, cell, note, outside, row, sheet, title};
use crate::field::{FieldEvent, TextField};
use crate::local::Local;
use crate::theme::Palette;
use crate::theme::size::{RADIUS, S1, S2, S3, S4, TIGHT};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, dot, segmented};

/// A saved connection and its AI settings.
#[derive(Debug)]
pub(super) struct Conn {
    pub saved: SavedConnection,
    pub ai: ConnectionAi,
    /// The schemas of its cached catalog, to pick the AI's scope from.
    pub schemas: Box<[Box<str>]>,
}

/// A change to one connection's AI settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Change {
    Access(AiAccess),
    Privacy(AiPrivacy),
    Scope(AiScope),
    /// What other AI apps see of it.
    Sharing(Sharing),
}

/// What the AI may read on one connection, being edited in place.
pub(super) struct Scoping {
    pub id: i64,
    /// Schemas and schema.tables, as typed.
    pub field: Entity<TextField>,
    /// Why the typed text couldn't be read.
    pub error: Option<Box<str>>,
    _events: Subscription,
}

/// A change that lets the AI do or see more of production, waiting for the
/// database's name.
#[derive(Debug, Clone)]
pub(super) struct Raise {
    pub id: i64,
    pub change: Change,
}

/// A level's name, as the screens say it.
pub(super) const fn level_name(access: AiAccess) -> &'static str {
    match access {
        AiAccess::SuggestOnly => "Suggest only",
        AiAccess::Read => "Read",
        AiAccess::DraftWrites => "Draft writes",
    }
}

/// What the assistant may send, in a few words, for the audit log.
fn privacy_words(privacy: AiPrivacy) -> String {
    format!(
        "query text {}, {}, personal columns {}",
        if privacy.query_text {
            "sent"
        } else {
            "not sent"
        },
        if privacy.sends_data() {
            format!("up to {} rows", privacy.sample_rows)
        } else {
            "no rows".to_owned()
        },
        personal_name(privacy.personal).to_lowercase()
    )
}

const fn personal_name(personal: Personal) -> &'static str {
    match personal {
        Personal::Never => "Never",
        Personal::Redacted => "Redacted",
        Personal::Sent => "Sent",
    }
}

/// Seconds, as the screens write a limit.
fn secs(limit: std::time::Duration) -> String {
    format!("{} s", limit.as_secs())
}

/// What the AI reads on `conn`, at its level, and as whom.
fn reads(conn: &Conn) -> String {
    let scope = &conn.ai.scope;
    let what = if scope.is_everything() {
        format!("All {} can read", conn.saved.user)
    } else {
        scope.text()
    };
    if conn.saved.ai_access == AiAccess::SuggestOnly {
        format!("{what} · nothing runs")
    } else {
        format!("{what} · read-only")
    }
}

impl Settings {
    /// What the AI may do on one saved connection: how far it goes, what it
    /// reads, and what it is sent.
    pub(super) fn connection_page(
        &self,
        conn: &Conn,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        if let Some(raise) = self
            .raise
            .as_ref()
            .filter(|raise| raise.id == conn.saved.id)
        {
            return self.raise_card(conn, &raise.change, palette, cx);
        }
        let limits = Limits::default();
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(Self::back(palette, Page::General, cx))
            .child(title(
                palette,
                conn.saved.title(),
                "What the AI may do here, and what it is sent.",
            ))
            .child(self.goes_card(conn, palette, cx))
            .child(sent_card(conn, palette, cx))
            .child(div().px(px(S4)).child(note(
                palette,
                format!(
                    "The server holds it to this, not the prompt: it signs in as {}, in a read-only \
                     session of its own, stopped after {} and at most {} rows. It never changes the \
                     schema, roles, grants or settings. Everything it runs, and every change here, is \
                     in the audit log on this Mac.",
                    conn.saved.user,
                    secs(limits.statement_timeout),
                    crate::units::grouped(u64::from(limits.rows))
                ),
            )))
    }

    /// How far it goes, and what it may read.
    fn goes_card(&self, conn: &Conn, palette: &Palette, cx: &Context<Self>) -> Div {
        let id = conn.saved.id;
        let says = match conn.saved.ai_access {
            AiAccess::SuggestOnly => "It writes SQL as text. Only you run it.",
            AiAccess::Read => "It runs SELECTs itself, read-only, to answer you.",
            AiAccess::DraftWrites => "It reads, and drafts changes that each wait for you.",
        };
        let levels = segmented(
            palette,
            SharedString::from(format!("access-{id}")),
            AiAccess::ALL.map(|level| (level, level_name(level), None)),
            conn.saved.ai_access,
            cx,
            move |settings, level, window, cx| {
                settings.ask_change(id, Change::Access(level), window, cx);
            },
        );
        let editing = self.scoping.as_ref().filter(|scoping| scoping.id == id);
        let label = if conn.ai.scope.is_everything() {
            "Limit\u{2026}"
        } else {
            "Change\u{2026}"
        };
        let limit = editing.is_none().then(|| {
            Button::new("scope", label)
                .render(palette)
                .debug_selector(|| "scope".to_owned())
                .on_click(cx.listener(move |settings, _, window, cx| {
                    settings.edit_scope(id, window, cx);
                }))
        });
        sheet(palette)
            .child(choice("How far it goes", says, levels, palette))
            .child(choice(
                "What it may read",
                reads(conn),
                div().children(limit),
                palette,
            ))
            .children(editing.map(|scoping| {
                div()
                    .px(px(S4))
                    .pb(px(S2))
                    .child(scope_editor(conn, scoping, palette, cx))
            }))
    }

    /// Opens the scope of connection `id` in place, as it is now.
    pub(super) fn edit_scope(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(conn) = self.conn(id) else {
            return;
        };
        let text = conn.ai.scope.text();
        let field =
            cx.new(|cx| TextField::new(&text, cx).with_placeholder("billing, public.orders"));
        let events = cx.subscribe(&field, |settings, _, event: &FieldEvent, cx| match event {
            FieldEvent::Submit => settings.save_scope(cx),
            FieldEvent::Changed => {
                if let Some(scoping) = &mut settings.scoping {
                    scoping.error = None;
                }
                cx.notify();
            }
        });
        field.read(cx).focus_handle(cx).focus(window, cx);
        self.scoping = Some(Scoping {
            id,
            field,
            error: None,
            _events: events,
        });
        cx.notify();
    }

    /// Puts `schema` in the typed scope, or takes it out.
    fn toggle_schema(&mut self, schema: &str, cx: &mut Context<Self>) {
        let Some(scoping) = &mut self.scoping else {
            return;
        };
        match AiScope::parse(scoping.field.read(cx).text()) {
            Ok(scope) => {
                let text = scope.toggled(schema).text();
                scoping
                    .field
                    .update(cx, |field, cx| field.set_text(&text, cx));
            }
            Err(error) => scoping.error = Some(error.0),
        }
        cx.notify();
    }

    /// Reads the typed scope and asks for it: a wider one on production
    /// waits for the database's name.
    fn save_scope(&mut self, cx: &mut Context<Self>) {
        let Some(scoping) = &mut self.scoping else {
            return;
        };
        match AiScope::parse(scoping.field.read(cx).text()) {
            Ok(scope) => {
                let id = scoping.id;
                self.scoping = None;
                self.ask(id, Change::Scope(scope), cx);
            }
            Err(error) => {
                scoping.error = Some(error.0);
                cx.notify();
            }
        }
    }

    /// Asks for `change` on connection `id`: on production, a step up waits
    /// for the database's name; anything else is made at once.
    pub(super) fn ask_change(
        &mut self,
        id: i64,
        change: Change,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ask(id, change, cx) {
            self.confirm
                .update(cx, |field, cx| field.focus_handle(cx).focus(window, cx));
        }
    }

    /// Makes `change` on connection `id`, or keeps it waiting for the
    /// database's name; returns whether it waits.
    fn ask(&mut self, id: i64, change: Change, cx: &mut Context<Self>) -> bool {
        let Some(conn) = self.conn(id) else {
            return false;
        };
        let protection = conn.saved.environment.protection;
        let asks = match &change {
            Change::Access(level) if *level == conn.saved.ai_access => return false,
            Change::Privacy(privacy) if *privacy == conn.ai.privacy => return false,
            Change::Sharing(level) if *level == conn.ai.shared => return false,
            Change::Scope(scope) if *scope == conn.ai.scope => {
                cx.notify();
                return false;
            }
            Change::Access(level) => {
                *level > conn.saved.ai_access && level.needs_typed_confirmation(protection)
            }
            Change::Privacy(privacy) => {
                privacy.needs_typed_confirmation(conn.ai.privacy, protection)
            }
            Change::Scope(scope) => scope.needs_typed_confirmation(&conn.ai.scope, protection),
            Change::Sharing(level) => level.needs_typed_confirmation(conn.ai.shared, protection),
        };
        if asks {
            self.raise = Some(Raise { id, change });
            self.confirm.update(cx, |field, cx| field.set_text("", cx));
        } else {
            self.make_change(id, change, cx);
        }
        cx.notify();
        asks
    }

    /// Makes the change waiting for the database's name, once it matches.
    pub(super) fn allow(&mut self, cx: &Context<Self>) {
        let Some(raise) = self.raise.take() else {
            return;
        };
        let typed_right = self
            .saved
            .as_ref()
            .and_then(|saved| saved.connections.iter().find(|c| c.saved.id == raise.id))
            .is_some_and(|conn| self.confirm.read(cx).text() == &*conn.saved.database);
        if typed_right {
            self.make_change(raise.id, raise.change, cx);
        } else {
            self.raise = Some(raise);
        }
    }

    /// Saves `change` with its audit entry, then reads everything again.
    fn make_change(&self, id: i64, change: Change, cx: &Context<Self>) {
        let Some(conn) = self.conn(id) else {
            return;
        };
        let protection = conn.saved.environment.protection;
        let what = match &change {
            Change::Access(level) => format!(
                "-- AI access on {}: {} → {}",
                conn.saved.title(),
                level_name(conn.saved.ai_access),
                level_name(*level)
            ),
            Change::Privacy(privacy) => format!(
                "-- AI privacy on {}: {} → {}",
                conn.saved.title(),
                privacy_words(conn.ai.privacy),
                privacy_words(*privacy)
            ),
            Change::Scope(scope) => format!(
                "-- What the AI may read on {}: {} → {}",
                conn.saved.title(),
                conn.ai.scope.words(),
                scope.words()
            ),
            Change::Sharing(level) => format!(
                "-- What other AI apps see of {}: {} → {}",
                conn.saved.title(),
                outside::level_name(conn.ai.shared),
                outside::level_name(*level)
            ),
        };
        // Copied for the store's thread.
        let (name, database, login) = (
            conn.saved.name.clone(),
            conn.saved.database.clone(),
            conn.saved.user.clone(),
        );
        let saving = cx.global::<Local>().ask(move |store| {
            let audit = Audit {
                scope: Scope {
                    connection: &name,
                    database: &database,
                },
                actor: Actor::Person,
                surface: Surface::Work,
                sql: &what,
                question: None,
                approved_by: Some(&login),
                outcome: "ok",
            };
            match change {
                Change::Access(level) => store.set_ai_access(id, level, &audit),
                Change::Privacy(privacy) => store.set_ai_privacy(id, privacy, &audit),
                Change::Scope(scope) => store.set_ai_scope(id, protection, &scope, &audit),
                Change::Sharing(level) => store.set_ai_shared(id, protection, level, &audit),
            }
        });
        cx.spawn(async move |settings, cx| {
            // A failure leaves the screen as it was: the reload shows it.
            saving.await;
            settings.update(cx, |_, cx| Self::reload(cx)).ok();
        })
        .detach();
    }

    /// Asks for the database's name before letting the AI do or see more of
    /// production.
    pub(super) fn raise_card(
        &self,
        conn: &Conn,
        change: &Change,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let database = &conn.saved.database;
        let RaiseWords {
            question,
            today,
            changes,
            never,
            allow,
            keep,
        } = raise_words(conn, change);
        let typed_right = self.confirm.read(cx).text() == &**database;
        let list = |title: &'static str, items: Vec<SharedString>| {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(S1))
                .p(px(S3))
                .rounded(px(RADIUS))
                .bg(rgb(palette.input))
                .child(div().small().semibold().child(title))
                .children(
                    items
                        .into_iter()
                        .map(|item| div().small().child(SharedString::from(format!("· {item}")))),
                )
        };
        div().pt(px(S4)).child(
            card(palette)
                .gap(px(S4))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(S2))
                        .child(dot(palette.hue(Hue::Red), 8.))
                        .child(div().title().child(question)),
                )
                .child(div().child(today))
                .child(
                    div()
                        .flex()
                        .gap(px(S3))
                        .child(list(
                            "What changes",
                            changes.into_iter().map(SharedString::from).collect(),
                        ))
                        .child(list(
                            "What never happens",
                            never.into_iter().map(SharedString::from).collect(),
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(TIGHT))
                        .child(
                            div()
                                .small()
                                .medium()
                                .text_color(rgb(palette.muted))
                                .child(SharedString::from(format!("Type {database} to confirm"))),
                        )
                        .child(div().w(px(320.)).child(self.confirm.clone())),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(S2))
                        .child(
                            Button::new("raise-keep", keep)
                                .render(palette)
                                .debug_selector(|| "raise-keep".to_owned())
                                .on_click(cx.listener(|settings, _, _, cx| {
                                    settings.raise = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("raise-allow", allow)
                                .kind(Kind::Primary)
                                .disabled(!typed_right)
                                .render(palette)
                                .debug_selector(|| "raise-allow".to_owned())
                                .on_click(cx.listener(|settings, _, _, cx| settings.allow(cx))),
                        ),
                )
                .child(note(
                    palette,
                    "Recorded in the audit log with your login and the time. You can lower it again with one click; lowering never asks.",
                )),
        )
    }
}

/// What the raise card says for one change.
struct RaiseWords {
    question: String,
    today: String,
    changes: Vec<String>,
    never: Vec<&'static str>,
    allow: &'static str,
    keep: String,
}

/// The question, what changes and what never happens, for `change`.
fn raise_words(conn: &Conn, change: &Change) -> RaiseWords {
    let name = conn.saved.title();
    let database = &conn.saved.database;
    let limits = Limits::default();
    let (question, today, changes, never, allow, keep) = match change {
        Change::Access(AiAccess::DraftWrites) => (
            format!("Let the AI draft writes on {name}?"),
            format!(
                "Today the AI may go as far as {}. With Draft writes, it may also prepare changes to rows on production; each waits for you.",
                level_name(conn.saved.ai_access).to_lowercase()
            ),
            vec![
                "The AI may prepare INSERT, UPDATE and DELETE".to_owned(),
                "Each one waits for you to approve it, one at a time".to_owned(),
                "An approved write runs in your session, not the AI's".to_owned(),
                "Reads as before: read-only session, with timeouts".to_owned(),
            ],
            vec![
                "A write running without your approval",
                "Schema changes, roles and grants",
                "Ending other sessions",
                "Running without the timeouts",
            ],
            "Allow drafted writes",
            format!("Keep {}", level_name(conn.saved.ai_access).to_lowercase()),
        ),
        Change::Access(_) => (
            format!("Let the AI run reads on {name}?"),
            format!(
                "Today the AI only writes SQL for you to run. With Read, it runs SELECTs itself to answer questions about {database} on production."
            ),
            vec![
                format!("The AI runs SELECTs on {database} without asking each time"),
                format!(
                    "Read-only session, {} timeout, {} lock timeout",
                    secs(limits.statement_timeout),
                    secs(limits.lock_timeout)
                ),
                format!(
                    "At most {} rows per answer",
                    crate::units::grouped(u64::from(limits.rows))
                ),
                "What it may see still follows AI privacy".to_owned(),
            ],
            vec![
                "INSERT, UPDATE, DELETE (that is Draft writes)",
                "Schema changes, roles and grants",
                "Ending other sessions",
                "Running without the timeouts",
            ],
            "Allow reads",
            "Keep suggest only".to_owned(),
        ),
        Change::Privacy(privacy) => (
            format!("Let the assistant send more of {name}?"),
            format!(
                "Today it sends {}. This sends {}.",
                privacy_words(conn.ai.privacy),
                privacy_words(*privacy)
            ),
            vec![
                if privacy.sends_data() {
                    format!(
                        "Up to {} rows of a table, and common values from statistics, may go to the model",
                        privacy.sample_rows
                    )
                } else {
                    "No rows or values from tables".to_owned()
                },
                match privacy.personal {
                    Personal::Never => "Personal columns' rows are left out".to_owned(),
                    Personal::Redacted => "Personal columns are sent as <redacted>".to_owned(),
                    Personal::Sent => "Personal columns are sent as they are".to_owned(),
                },
                "Every answer can show exactly what was sent".to_owned(),
            ],
            vec![
                "Passwords or keys, from anywhere",
                "Anything to a Sequelizer server: requests go straight to your provider",
            ],
            "Send more",
            "Keep it as it is".to_owned(),
        ),
        Change::Scope(scope) => return scope_words(conn, scope),
        Change::Sharing(_) => return sharing_words(conn),
    };
    RaiseWords {
        question,
        today,
        changes,
        never,
        allow,
        keep,
    }
}

/// What the raise card says for letting the AI read more: `scope`.
fn scope_words(conn: &Conn, scope: &AiScope) -> RaiseWords {
    RaiseWords {
        question: format!("Let the AI read more of {}?", conn.saved.title()),
        today: format!(
            "Today it may read {}. This lets it read {}.",
            conn.ai.scope.words(),
            scope.words()
        ),
        changes: vec![
            if scope.is_everything() {
                format!("Its reads reach every table {} can read", conn.saved.user)
            } else {
                format!("Its reads reach {}", scope.text())
            },
            "The assistant is told of those tables, names and columns".to_owned(),
            "Reads as before: read-only session, with timeouts".to_owned(),
            "What it may see of rows still follows AI privacy".to_owned(),
        ],
        never: vec![
            "INSERT, UPDATE, DELETE without your approval",
            "Schema changes, roles and grants",
            "Another login: it is always the connection's own",
        ],
        allow: "Allow it",
        keep: "Keep it as it is".to_owned(),
    }
}

/// What the raise card says for letting other AI apps read rows.
fn sharing_words(conn: &Conn) -> RaiseWords {
    let limits = Limits::default();
    RaiseWords {
        question: format!("Let other AI apps read rows of {}?", conn.saved.title()),
        today: format!(
            "As {} on {}. Claude Code, Codex, Cursor: whichever you add to, all of them may.",
            conn.saved.user,
            crate::windows::place_of(&conn.saved)
        ),
        changes: vec![
            "They run reads themselves, without asking you".to_owned(),
            "Up to 500 rows an answer go to that app’s AI provider".to_owned(),
            format!(
                "Read-only, and stopped after {}",
                secs(limits.statement_timeout)
            ),
        ],
        never: vec![
            "Personal columns leaving this Mac as they are",
            "Anything that changes a row, a table or a setting",
            "A query that isn’t kept in What they asked",
        ],
        allow: "Let them read rows",
        keep: format!("Keep it at {}", outside::level_name(conn.ai.shared)),
    }
}

/// What the AI may read on `conn`, being changed: the typed schemas and
/// tables, the cached schemas to press, and Save.
fn scope_editor(conn: &Conn, scoping: &Scoping, palette: &Palette, cx: &Context<Settings>) -> Div {
    let typed = AiScope::parse(scoping.field.read(cx).text()).ok();
    let chosen = typed.as_ref().unwrap_or(&conn.ai.scope);
    let user = &conn.saved.user;
    div()
        .flex()
        .flex_col()
        .gap(px(S2))
        .my(px(S2))
        .p(px(S3))
        .rounded(px(RADIUS))
        .bg(rgb(palette.input))
        .child(
            div()
                .small()
                .semibold()
                .child(format!("What the AI may read on {}", conn.saved.title())),
        )
        .child(note(
            palette,
            format!(
                "Schemas, or schema.table, separated by commas. Leave it empty for all {user} can read. The assistant is told only of these tables, and a read that reaches any other is refused."
            ),
        ))
        .child(div().max_w(px(560.)).child(scoping.field.clone()))
        .when(!conn.schemas.is_empty(), |d| {
            d.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(TIGHT))
                    .children(conn.schemas.iter().enumerate().map(|(i, schema)| {
                        let on = chosen.has_schema(schema);
                        // The chip's own copy of the name, for its click.
                        let name: Box<str> = schema.clone();
                        div()
                            .id(SharedString::from(format!("scope-schema-{i}")))
                            .px(px(S2))
                            .h(px(22.))
                            .flex()
                            .items_center()
                            .rounded(px(RADIUS))
                            .border_1()
                            .border_color(rgb(if on { palette.accent } else { palette.border }))
                            .bg(rgb(if on { palette.accent } else { palette.work }))
                            .text_color(rgb(if on { palette.on_accent } else { palette.work_text }))
                            .caption()
                            .cursor_pointer()
                            .child(schema.to_string())
                            .on_click(cx.listener(move |settings, _, _, cx| {
                                settings.toggle_schema(&name, cx);
                            }))
                    })),
            )
        })
        .children(scoping.error.as_ref().map(|error| {
            div()
                .small()
                .text_color(rgb(palette.danger))
                .child(error.to_string())
        }))
        .child(
            div()
                .flex()
                .gap(px(S2))
                .child(
                    Button::new("scope-save", "Save")
                        .kind(Kind::Primary)
                        .render(palette)
                        .on_click(cx.listener(|settings, _, _, cx| settings.save_scope(cx))),
                )
                .child(
                    Button::new("scope-cancel", "Cancel")
                        .render(palette)
                        .on_click(cx.listener(|settings, _, _, cx| {
                            settings.scoping = None;
                            cx.notify();
                        })),
                ),
        )
}

/// An environment, with its colour.
pub(super) fn environment_cell(palette: &Palette, environment: &Environment) -> Div {
    cell(110.)
        .flex()
        .items_center()
        .gap(px(TIGHT))
        .small()
        .child(dot(palette.hue(environment.hue), 7.))
        .child(environment.name.to_string())
}

/// One setting: its name over what it means, and its control.
fn choice(
    name: &'static str,
    says: impl Into<SharedString>,
    control: impl IntoElement,
    palette: &Palette,
) -> Div {
    row(palette)
        .py(px(S3))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(div().medium().child(name))
                .child(note(palette, says)),
        )
        .child(control)
}

/// What goes to the model with a question.
fn sent_card(conn: &Conn, palette: &Palette, cx: &Context<Settings>) -> Div {
    let id = conn.saved.id;
    let now = conn.ai.privacy;
    let ask = move |settings: &mut Settings,
                    privacy: AiPrivacy,
                    window: &mut Window,
                    cx: &mut Context<Settings>| {
        settings.ask_change(id, Change::Privacy(privacy), window, cx);
    };
    let text = segmented(
        palette,
        SharedString::from(format!("text-{id}")),
        [(true, "Sent", None), (false, "Not sent", None)],
        now.query_text,
        cx,
        move |settings, query_text, window, cx| {
            ask(settings, AiPrivacy { query_text, ..now }, window, cx);
        },
    );
    let rows = segmented(
        palette,
        SharedString::from(format!("rows-{id}")),
        [(0, "None", None), (SAMPLE_ROWS, "Up to 50", None)],
        // Any number kept before is "some".
        if now.sends_data() { SAMPLE_ROWS } else { 0 },
        cx,
        move |settings, sample_rows, window, cx| {
            ask(settings, AiPrivacy { sample_rows, ..now }, window, cx);
        },
    );
    let personal = segmented(
        palette,
        SharedString::from(format!("personal-{id}")),
        Personal::ALL.map(|p| (p, personal_name(p), None)),
        now.personal,
        cx,
        move |settings, personal, window, cx| {
            ask(settings, AiPrivacy { personal, ..now }, window, cx);
        },
    );
    let always = div()
        .small()
        .text_color(rgb(palette.muted))
        .child("Always sent");
    sheet(palette)
        .child(choice(
            "Names, types and sizes",
            "The tables and columns: it can\u{2019}t help without them.",
            always,
            palette,
        ))
        .child(choice(
            "Your queries",
            "The SQL in the tab you ask about.",
            text,
            palette,
        ))
        .child(choice(
            "Rows and common values",
            "What an answer found, so that it can say what it means.",
            rows,
            palette,
        ))
        .child(choice(
            "Personal columns",
            "Those marked Personal in Meaning, or [pii] in a comment.",
            personal,
            palette,
        ))
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::Protection;

    use super::*;

    #[test]
    fn the_rows_choice_says_the_number_it_sends() {
        // The segmented control's label is fixed text.
        assert_eq!(SAMPLE_ROWS, 50);
    }

    #[test]
    fn privacy_reads_as_words_for_the_audit_log() {
        assert_eq!(
            privacy_words(AiPrivacy::default_for(Protection::Protected)),
            "query text sent, no rows, personal columns never"
        );
        assert_eq!(
            privacy_words(AiPrivacy::default_for(Protection::Shared)),
            "query text sent, up to 50 rows, personal columns redacted"
        );
    }
}
