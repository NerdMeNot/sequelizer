//! A table's Knowledge tab: what people (and the AI, with their say)
//! know about the table, as facts, which go with every question that
//! needs it. Read them, fill them in on a form (never free text), tell the
//! AI something for it to turn into facts, see each version field by field
//! and bring one back, and keep or undo each fact the AI proposes. A fact
//! about a column the table lost is marked, and offered to move or drop.
//!
//! A text written before facts existed is shown as it was, with a way to
//! turn it into facts.
//!
//! Everything here is Sequelizer's own file: nothing is read from the
//! database to show it.

use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, KeyBinding,
    ParentElement, Render, SharedString, Styled, Subscription, Task, Window, actions, div,
    prelude::*, px, rgb,
};
use sequelizer_context::facts::{self, Facts, FieldChange};
use sequelizer_context::knowledge::{self, Diff, KNOWLEDGE_TOKENS, Line};
use sequelizer_context::{Change, Column, Name, Table};
use sequelizer_engine::TableDetails;
use sequelizer_engine::{AiAccess, Protection};
use sequelizer_store::{
    ConnectionAi, Elsewhere, Environment, Knowledge, Proposal, Scope, Store, Write,
};

use crate::field::{FieldEvent, TextField};
use crate::local::Local;
use crate::markdown;
use crate::theme::size::{RADIUS, S1, S2, S3, S4, S6};
use crate::theme::ty::Type;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind, dot};
use crate::units;

pub(in crate::shell) mod draft;
mod form;
mod sheet;

use form::FormFields;

actions!(knowledge, [Save, Cancel, KeepChanges, UndoChanges]);

const CONTEXT: &str = "Knowledge";

pub fn bind_keys(cx: &mut App) {
    let c = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("cmd-s", Save, c),
        KeyBinding::new("escape", Cancel, c),
        KeyBinding::new("cmd-enter", KeepChanges, c),
    ]);
}

/// What the tab has read from the store.
enum Read {
    Reading,
    /// The store couldn't be read; the reason.
    Failed(SharedString),
    Ready(Box<Ready>),
}

struct Ready {
    current: Option<Knowledge>,
    /// Today's facts, read once: `None` for prose or nothing.
    facts: Option<Facts>,
    proposal: Option<Proposal>,
    versions: u32,
    /// The table on the database's other environments, in pipeline order.
    elsewhere: Vec<Elsewhere>,
    /// This saved connection's AI privacy and login, for the draft card.
    ai: Option<ConnectionAi>,
}

/// Where a table's knowledge is kept, and what to compare it with.
#[derive(Debug, Clone)]
pub struct KnowledgeScope {
    /// The store's keys: a database's (`database:<id>`, empty) for a saved
    /// connection on its own database, else the connection's label and
    /// the database.
    pub key: (Box<str>, Box<str>),
    /// The database and this connection, when the text is the database's:
    /// to say how its other environments have the table.
    pub group: Option<(i64, i64)>,
    /// This window's environment and how far the AI may go on it: for
    /// what a draft may read.
    pub environment: Option<Environment>,
    pub access: AiAccess,
}

/// "Fill in with AI", from the card before anything is sent to the
/// answer.
#[derive(Debug, Clone, PartialEq)]
enum Drafting {
    /// The card: what will be read, and where from.
    Choosing { values: bool },
    Working {
        values: bool,
        /// What the person told the AI, to turn into facts.
        note: Option<Box<str>>,
    },
    Failed {
        said: SharedString,
        fix: SharedString,
    },
}

/// History, while open: the versions, newest first, and the one shown.
struct History {
    versions: Vec<Knowledge>,
    picked: usize,
}

/// What a waiting proposal changes: facts a field at a time, or (for one
/// written before facts existed) lines.
enum Proposed<'a> {
    Facts {
        before: Box<Facts>,
        after: Box<Facts>,
        changes: Vec<FieldChange>,
    },
    Prose(Diff<'a>),
}

impl Proposed<'_> {
    fn count(&self) -> usize {
        match self {
            Self::Facts { changes, .. } => changes.len(),
            Self::Prose(diff) => diff.changes,
        }
    }
}

/// The facts of a text, if it is facts that read.
fn facts_of(text: &str) -> Option<Facts> {
    facts::is_facts(text)
        .then(|| facts::read_table(text).ok())
        .flatten()
}

fn proposed<'a>(current: Option<&'a Knowledge>, proposal: &'a Proposal) -> Proposed<'a> {
    match facts_of(&proposal.text) {
        Some(after) => {
            let before = current.and_then(|c| facts_of(&c.text)).unwrap_or_default();
            let changes = facts::changes(&before, &after);
            Proposed::Facts {
                before: Box::new(before),
                after: Box::new(after),
                changes,
            }
        }
        None => Proposed::Prose(knowledge::diff(
            current.map_or("", |c| &c.text),
            &proposal.text,
        )),
    }
}

pub struct KnowledgeView {
    appearance: Appearance,
    focus: FocusHandle,
    /// Where the text is kept, and the database's other environments.
    scope: KnowledgeScope,
    name: Name,
    /// The table's columns, once its details are read: to check the facts
    /// against, and what a form lists.
    table: Option<Table>,
    read: Read,
    /// The form, while the person fills it in.
    form: Option<FormFields>,
    /// "Tell the AI something".
    note: Entity<TextField>,
    history: Option<History>,
    /// For the waiting proposal: which of its changes are kept.
    kept: Vec<bool>,
    /// A write the person asked for failed: why.
    failed: Option<SharedString>,
    drafting: Option<Drafting>,
    reading: Option<Task<()>>,
    /// The form was asked for before the facts were read: it opens on
    /// them once they are, never on nothing.
    wants_form: bool,
    _note_events: Subscription,
}

impl Focusable for KnowledgeView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

/// What the tab tells the table view.
pub enum KnowledgeEvent {
    /// The text changed: what the assistant knows did too.
    Changed,
    /// Draft the facts with the AI: see [`KnowledgeView::draft_ask`].
    Draft,
}

impl EventEmitter<KnowledgeEvent> for KnowledgeView {}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn seconds(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// A size in tokens as people read it: "1.1 k tokens".
fn tokens_words(tokens: usize) -> String {
    let tokens = u64::try_from(tokens).unwrap_or(u64::MAX);
    format!("{} tokens", units::compact(tokens))
}

impl KnowledgeView {
    pub fn new(
        scope: KnowledgeScope,
        name: Name,
        appearance: Appearance,
        cx: &mut Context<Self>,
    ) -> Self {
        let note = cx.new(|cx| {
            TextField::new("", cx)
                .with_placeholder("Refunds moved to billing.refunds in March…")
                .with_appearance(appearance)
        });
        let events = cx.subscribe(&note, |view, _, event: &FieldEvent, cx| match event {
            FieldEvent::Changed => cx.notify(),
            FieldEvent::Submit => view.turn_note(cx),
        });
        let mut view = Self {
            appearance,
            focus: cx.focus_handle(),
            scope,
            name,
            table: None,
            read: Read::Reading,
            form: None,
            note,
            history: None,
            kept: Vec::new(),
            failed: None,
            drafting: None,
            reading: None,
            wants_form: false,
            _note_events: events,
        };
        view.load(cx);
        view
    }

    pub fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        self.note
            .update(cx, |note, cx| note.set_appearance(appearance, cx));
    }

    /// The table's columns, from its details.
    pub fn set_table(&mut self, details: &TableDetails, cx: &mut Context<Self>) {
        let columns = details
            .columns
            .iter()
            .map(|column| Column::new(&column.name, &column.type_name))
            .collect();
        let first = self.table.is_none();
        self.table = Some(Table::new(self.name.clone(), columns));
        if first {
            self.dev_start(cx);
        }
        cx.notify();
    }

    /// Columns described, of the table's columns, once both are read.
    pub fn known_columns(&self) -> Option<(usize, usize)> {
        let table = self.table.as_ref()?;
        self.ready()?;
        // As the Atlas counts them: a column is known once described, or
        // when answers need nothing of it (a key says what it is).
        let total = table.columns.len();
        let facts = self.facts();
        let undescribed: Vec<&str> = facts.map_or_else(
            || table.columns.iter().map(|c| &*c.name).collect(),
            |f| f.undescribed(table),
        );
        let needed = sequelizer_context::atlas::needs(table, facts);
        let unknown = undescribed
            .iter()
            .filter(|c| needed.iter().any(|n| n.needed.column() == Some(**c)))
            .count();
        Some((total.saturating_sub(unknown), total))
    }

    /// The table's columns, from a catalog: the Atlas's table page.
    pub fn set_catalog_table(&mut self, table: &Table, cx: &mut Context<Self>) {
        let first = self.table.is_none();
        // The view keeps its own copy of the table's columns.
        self.table = Some(table.clone());
        if first {
            self.dev_start(cx);
        }
        cx.notify();
    }

    /// Opens the form on today's facts: the Atlas's Edit.
    pub fn open_facts_form(&mut self, cx: &mut Context<Self>) {
        self.open_form(cx);
    }

    /// For development, never in normal use, once the columns are read.
    /// `SEQUELIZER_DEV_DRAFT=1`: the draft card; `catalog!` or `values!`
    /// presses Draft from that source. `SEQUELIZER_DEV_FACTS=edit` opens
    /// the form, `history` History, `note:<text>` tells the AI that.
    fn dev_start(&mut self, cx: &mut Context<Self>) {
        if let Ok(given) = std::env::var("SEQUELIZER_DEV_DRAFT") {
            self.choose_draft(cx);
            match given.as_str() {
                "catalog!" => self.start_draft(false, cx),
                "values!" => self.start_draft(true, cx),
                _ => {}
            }
        }
        match std::env::var("SEQUELIZER_DEV_FACTS").as_deref() {
            Ok("edit") => self.open_form(cx),
            Ok("history") => self.open_history(cx),
            Ok(other) => {
                if let Some(note) = other.strip_prefix("note:") {
                    self.note.update(cx, |field, cx| field.set_text(note, cx));
                    self.turn_note(cx);
                }
            }
            Err(_) => {}
        }
    }
    /// Runs `job` with the store and this table's scope, on the store's
    /// thread.
    fn ask<T, F>(&self, cx: &App, job: F) -> impl Future<Output = Option<T>> + use<T, F>
    where
        T: Send + 'static,
        F: FnOnce(&mut Store, Scope<'_>, &Name) -> T + Send + 'static,
    {
        // Owned by the store's job.
        let (label, database, name) = (
            self.scope.key.0.clone(),
            self.scope.key.1.clone(),
            self.name.clone(),
        );
        let asking = cx.try_global::<Local>().map(|local| {
            local.ask(move |store| {
                let scope = Scope {
                    connection: &label,
                    database: &database,
                };
                job(store, scope, &name)
            })
        });
        async move {
            match asking {
                Some(asking) => asking.await,
                None => None,
            }
        }
    }

    /// Reads the text, its waiting proposal and how many versions there
    /// are.
    fn load(&mut self, cx: &Context<Self>) {
        let group = self.scope.group;
        let protection = self
            .scope
            .environment
            .as_ref()
            .map_or(Protection::Protected, |e| e.protection);
        let asking = self.ask(cx, move |store, scope, name| {
            let current = store.knowledge(scope, Some(name))?;
            Ok::<_, sequelizer_store::Error>(Ready {
                facts: current.as_ref().and_then(|c| facts_of(&c.text)),
                current,
                proposal: store.knowledge_proposal(scope, Some(name))?,
                versions: store.knowledge_version_count(scope, Some(name))?,
                elsewhere: match group {
                    Some((group, me)) => store.tables_elsewhere(group, me, name)?,
                    None => Vec::new(),
                },
                ai: match group {
                    Some((_, me)) => Some(store.connection_ai(me, protection)?),
                    None => None,
                },
            })
        });
        self.reading = Some(cx.spawn(async move |view, cx| {
            let read = asking.await;
            view.update(cx, |view, cx| {
                view.read = match read {
                    Some(Ok(ready)) => {
                        view.kept = ready.proposal.as_ref().map_or_else(Vec::new, |p| {
                            vec![true; proposed(ready.current.as_ref(), p).count()]
                        });
                        Read::Ready(Box::new(ready))
                    }
                    Some(Err(error)) => Read::Failed(error.to_string().into()),
                    None => Read::Failed("Sequelizer's own file isn't open.".into()),
                };
                if std::mem::take(&mut view.wants_form) {
                    view.open_form(cx);
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn ready(&self) -> Option<&Ready> {
        match &self.read {
            Read::Ready(ready) => Some(ready),
            Read::Reading | Read::Failed(_) => None,
        }
    }

    fn text(&self) -> &str {
        self.ready()
            .and_then(|ready| ready.current.as_ref())
            .map_or("", |current| &current.text)
    }

    /// Today's facts, when the text is facts.
    fn facts(&self) -> Option<&Facts> {
        self.ready()?.facts.as_ref()
    }

    /// How the table changed since the text was written, if it did.
    fn changed(&self) -> Option<Change> {
        let current = self.ready()?.current.as_ref()?;
        if current.text.trim().is_empty() {
            return None;
        }
        knowledge::since(current.shape.as_deref()?, self.table.as_ref()?)
    }

    /// The columns the text was written against: kept beside it, or (for
    /// a text older than that) this environment's.
    fn written_shape(&self) -> Option<String> {
        let current = self.ready()?.current.as_ref()?;
        if current.text.trim().is_empty() {
            return None;
        }
        match current.shape.as_deref() {
            Some(shape) => Some(shape.to_owned()),
            None => self.table.as_ref().map(knowledge::shape),
        }
    }

    /// A change made to the table earlier in the pipeline, not here yet:
    /// the first environment ahead whose table differs from the text,
    /// while this one still matches it.
    fn on_its_way(&self) -> Option<(&Elsewhere, Change)> {
        if self.changed().is_some() {
            return None;
        }
        let shape = self.written_shape()?;
        self.ready()?
            .elsewhere
            .iter()
            .filter(|e| e.ahead)
            .find_map(|e| knowledge::since(&shape, e.table.as_ref()?).map(|change| (e, change)))
    }

    /// Keeps `text` as the newest version, then reads it back.
    fn write(&self, text: String, what: String, by_ai: bool, cx: &Context<Self>) {
        let shape = self.table.as_ref().map(knowledge::shape);
        let writing = self.ask(cx, move |store, scope, name| {
            let at = SystemTime::now();
            let before = store
                .knowledge(scope, Some(name))?
                .and_then(|k| facts::read_table(&k.text).ok())
                .unwrap_or_default();
            let write = Write {
                text: &text,
                shape: shape.as_deref(),
                by_ai,
                what: &what,
                at,
            };
            let id = store.write_knowledge(scope, Some(name), write)?;
            // Where each changed fact came from, for the Atlas.
            if let Ok(after) = facts::read_table(&text) {
                crate::shell::atlas::note_written(store, scope, name, &before, &after, by_ai, at)?;
            }
            Ok::<_, sequelizer_store::Error>(id)
        });
        cx.spawn(async move |view, cx| {
            let wrote = writing.await;
            view.update(cx, |view, cx| {
                view.failed = match wrote {
                    Some(Ok(_)) => None,
                    Some(Err(error)) => Some(error.to_string().into()),
                    None => Some("Sequelizer's own file isn't open.".into()),
                };
                view.form = None;
                view.history = None;
                view.load(cx);
                cx.emit(KnowledgeEvent::Changed);
            })
            .ok();
        })
        .detach();
    }

    /// The form on today's facts, without moving the keyboard.
    fn open_form(&mut self, cx: &mut Context<Self>) {
        let Some(table) = self.table.clone() else {
            return;
        };
        if self.ready().is_none() {
            self.wants_form = true;
            return;
        }
        let facts = self.facts().cloned().unwrap_or_default();
        self.form = Some(FormFields::new(&facts, &table, self.appearance, cx));
        self.history = None;
        self.drafting = None;
        cx.notify();
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(form) = &mut self.form {
            if form.menu.take().is_none() {
                self.form = None;
            }
        } else if self.drafting.is_some() {
            self.drafting = None;
        } else if self.history.is_some() {
            self.history = None;
        } else if self.ready().is_some_and(|ready| ready.proposal.is_some()) {
            self.undo_all(cx);
            return;
        }
        cx.notify();
    }

    /// The text says what it said, and is no longer out of date.
    fn still_right(&self, cx: &Context<Self>) {
        let text = self.text().to_owned();
        self.write(
            text,
            "You said it's still right after the table changed".to_owned(),
            false,
            cx,
        );
    }

    /// Moves the facts about a renamed column to its new name.
    fn move_facts(&self, from: &str, to: &str, cx: &Context<Self>) {
        let Some(facts) = self.facts() else {
            return;
        };
        let text = facts.renamed(from, to).to_yaml();
        self.write(text, format!("You moved {from}'s facts to {to}"), false, cx);
    }

    /// Drops the facts about columns the table no longer has.
    fn drop_gone(&self, cx: &Context<Self>) {
        let (Some(facts), Some(table)) = (self.facts(), self.table.as_ref()) else {
            return;
        };
        let (fitted, dropped) = facts.fitted(table);
        let what = match dropped {
            1 => "You removed a fact about a column that's gone".to_owned(),
            n => format!("You removed {n} facts about columns that are gone"),
        };
        self.write(fitted.to_yaml(), what, false, cx);
    }

    /// Sends what the person told the AI, to come back as facts to keep.
    fn turn_note(&mut self, cx: &mut Context<Self>) {
        let note = self.note.read(cx).text().trim();
        if note.is_empty() || matches!(self.drafting, Some(Drafting::Working { .. })) {
            return;
        }
        // The draft's own copy of the words.
        let note: Box<str> = note.into();
        self.drafting = Some(Drafting::Working {
            values: false,
            note: Some(note),
        });
        cx.emit(KnowledgeEvent::Draft);
        cx.notify();
    }

    fn open_history(&self, cx: &Context<Self>) {
        let asking = self.ask(cx, |store, scope, name| {
            store.knowledge_versions(scope, Some(name))
        });
        cx.spawn(async move |view, cx| {
            let versions = asking.await.and_then(Result::ok).unwrap_or_default();
            view.update(cx, |view, cx| {
                view.form = None;
                // The newest is today's text: show the one before it.
                view.history = Some(History {
                    picked: usize::from(versions.len() > 1),
                    versions,
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn pick(&mut self, at: usize, cx: &mut Context<Self>) {
        if let Some(history) = &mut self.history {
            history.picked = at;
            cx.notify();
        }
    }

    fn bring_back(&self, cx: &Context<Self>) {
        let Some(version) = self
            .history
            .as_ref()
            .and_then(|history| history.versions.get(history.picked))
        else {
            return;
        };
        let what = format!(
            "You brought back the version from {}",
            units::ago(now(), seconds(version.at))
        );
        // Copied: the store keeps it as a new version.
        let text = version.text.to_string();
        self.write(text, what, false, cx);
    }

    fn toggle(&mut self, change: usize, cx: &mut Context<Self>) {
        if let Some(kept) = self.kept.get_mut(change) {
            *kept = !*kept;
            cx.notify();
        }
    }

    /// Keeps the proposal's changes the person left kept, and lets the
    /// proposal go.
    fn keep(&self, cx: &Context<Self>) {
        let Some(ready) = self.ready() else {
            return;
        };
        let Some(proposal) = &ready.proposal else {
            return;
        };
        let proposed = proposed(ready.current.as_ref(), proposal);
        let changes = proposed.count();
        let kept = self.kept.iter().filter(|kept| **kept).count();
        if kept == 0 {
            self.undo_all(cx);
            return;
        }
        let text = match &proposed {
            Proposed::Facts { before, after, .. } => {
                facts::apply(before, after, &self.kept).to_yaml()
            }
            Proposed::Prose(diff) => diff.apply(&self.kept),
        };
        let what = if kept == changes {
            format!("You kept the AI's changes: {}", proposal.why)
        } else {
            format!(
                "You kept {kept} of the AI's {changes} changes: {}",
                proposal.why
            )
        };
        self.write(text, what, true, cx);
    }

    fn undo_all(&self, cx: &Context<Self>) {
        let dropping = self.ask(cx, |store, scope, name| {
            store.drop_knowledge_proposal(scope, Some(name))
        });
        cx.spawn(async move |view, cx| {
            dropping.await;
            view.update(cx, |view, cx| view.load(cx)).ok();
        })
        .detach();
    }
}

impl Render for KnowledgeView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        let main = match &self.read {
            Read::Reading => div()
                .text_color(rgb(palette.muted))
                .child("Reading what's known…"),
            Read::Failed(why) => div().text_color(rgb(palette.danger)).child(format!(
                "What's known about this table couldn't be read: {why}"
            )),
            Read::Ready(_) => self.main(palette, cx),
        };
        div()
            .id("knowledge")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|view, _: &Save, _, cx| view.save(cx)))
            .on_action(cx.listener(|view, _: &Cancel, _, cx| view.cancel(cx)))
            .on_action(cx.listener(|view, _: &KeepChanges, _, cx| view.keep(cx)))
            .on_action(cx.listener(|view, _: &UndoChanges, _, cx| view.undo_all(cx)))
            .flex_1()
            .min_h_0()
            // Narrower than its text, the text wraps and the aside stays in
            // view, rather than the row growing past the window's edge.
            .min_w_0()
            .overflow_y_scroll()
            .p(px(S6))
            .flex()
            .items_start()
            .gap(px(S6))
            .child(div().flex_1().min_w_0().max_w(px(860.)).child(main))
            .children(
                (matches!(self.read, Read::Ready(_)) && self.form.is_none())
                    .then(|| self.aside(palette, cx)),
            )
    }
}

/// A card on the tab's ground.
fn card(palette: &Palette) -> Div {
    div()
        .bg(rgb(palette.work))
        .border_1()
        .border_color(rgb(palette.border))
        .rounded(px(RADIUS * 2.))
        .overflow_hidden()
}

/// A change already made to the table earlier in the pipeline: the text
/// still matches here, and will need it when it lands.
fn on_its_way_bar(there: &Elsewhere, change: &Change, palette: &Palette) -> Div {
    bar(palette, palette.chip, palette.accent).child(
        div()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(S1))
            .child(div().semibold().child(format!(
                "A change is on its way from {}",
                there.environment.name
            )))
            .child(div().small().child(format!("{change}.")))
            .child(div().small().text_color(rgb(palette.muted)).child(
                "The facts match this environment. Update them when the change lands here.",
            )),
    )
}

/// A bar over the facts: a proposal waiting, the table changed, a
/// version shown.
fn bar(palette: &Palette, tint: u32, edge: u32) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(S3))
        .px(px(S4))
        .py(px(S3))
        .rounded(px(RADIUS * 2.))
        .border_1()
        .border_color(rgb(edge))
        .bg(rgb(tint))
        .text_color(rgb(palette.work_text))
}

/// One line of a prose text as its markdown draws it.
fn line_view(line: &str, palette: &Palette) -> Div {
    match sequelizer_context::blocks(line).first() {
        Some(block) => markdown::block_view(block, palette),
        // A blank line keeps its height.
        None => div().h(px(S3)),
    }
}

/// A prose diff's line: its sign in a narrow column, the line drawn as the
/// text draws it, tinted green when added and struck through when removed
/// (or the other way round when the change is undone).
fn diff_line(sign: &str, line: &str, added: bool, undone: bool, palette: &Palette) -> Div {
    let shows = added != undone;
    div()
        .flex()
        .items_center()
        .gap(px(S2))
        .px(px(S2))
        .rounded(px(RADIUS))
        .bg(rgb(if added {
            palette.added
        } else {
            palette.removed
        }))
        .when(undone, |d| d.opacity(0.55))
        .child(
            div()
                .flex_none()
                .w(px(12.))
                .mono()
                .text_color(rgb(if added { palette.ok } else { palette.danger }))
                .child(sign.to_owned()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .when(!shows, |d| d.line_through().text_color(rgb(palette.muted)))
                .child(line_view(line, palette)),
        )
}

fn prose_diff(diff: &Diff<'_>, kept: Option<&[bool]>, palette: &Palette) -> Div {
    let rows: Vec<Div> = diff
        .lines
        .iter()
        .map(|line| match *line {
            Line::Same(text) => line_view(text, palette).px(px(S2) + px(12.) + px(S2)),
            Line::Removed(text, change) | Line::Added(text, change) => {
                let added = matches!(line, Line::Added(..));
                let undone = kept.is_some_and(|kept| !kept.get(change).copied().unwrap_or(true));
                diff_line(if added { "+" } else { "−" }, text, added, undone, palette)
            }
        })
        .collect();
    card(palette)
        .p(px(S3))
        .flex()
        .flex_col()
        .gap(px(2.))
        .children(rows)
}

impl KnowledgeView {
    fn main(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let Some(ready) = self.ready() else {
            return div();
        };
        let column = div().flex().flex_col().gap(px(S4));
        let column = column.children(self.failed.as_ref().map(|why| {
            div()
                .text_color(rgb(palette.danger))
                .child(format!("That wasn't kept: {why}"))
        }));
        if let Some(fields) = &self.form {
            return column.child(self.form_card(fields, palette, cx));
        }
        if let Some(proposal) = &ready.proposal {
            let proposed = proposed(ready.current.as_ref(), proposal);
            let body = match &proposed {
                Proposed::Facts { changes, .. } => {
                    Self::changes_card(changes, Some(&self.kept), palette, cx)
                }
                Proposed::Prose(diff) => prose_diff(diff, Some(&self.kept), palette),
            };
            return column
                .child(self.proposal_bar(proposal, proposed.count(), palette, cx))
                .child(body);
        }
        if let Some(history) = &self.history {
            return column.child(self.version_card(history, palette, cx));
        }
        if let Some(drafting) = &self.drafting {
            return column.child(self.draft_card(drafting, ready, palette, cx));
        }
        let column = column.children(self.stale_bar(palette, cx)).children(
            self.on_its_way()
                .map(|(there, change)| on_its_way_bar(there, &change, palette)),
        );
        if self.text().trim().is_empty() {
            return column.child(self.empty_card(palette, cx));
        }
        match &ready.facts {
            Some(facts) => column.child(self.facts_card(ready, facts, palette, cx)),
            None => column.child(self.prose_card(ready, palette, cx)),
        }
    }

    /// The card's top: when and by whom, and what can be done.
    fn status_row(
        &self,
        ready: &Ready,
        status: String,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .flex()
            .items_center()
            .gap(px(S2))
            .px(px(S4))
            .py(px(S2))
            .border_b_1()
            .border_color(rgb(palette.line))
            .child(
                // Narrow, the status wraps; the buttons keep their size.
                div()
                    .flex_1()
                    .min_w_0()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(status),
            )
            .child(
                Button::new("knowledge-history", format!("History · {}", ready.versions))
                    .kind(Kind::Quiet)
                    .small()
                    .render(palette)
                    .on_click(cx.listener(|view, _, _, cx| view.open_history(cx))),
            )
            .child(
                Button::new("knowledge-improve", "Fill in with AI…")
                    .small()
                    .render(palette)
                    .on_click(cx.listener(|view, _, _, cx| view.choose_draft(cx))),
            )
            .child(
                Button::new("knowledge-edit", "Edit")
                    .small()
                    .disabled(self.table.is_none())
                    .render(palette)
                    .on_click(cx.listener(|view, _, window, cx| view.edit(window, cx))),
            )
    }

    fn who(current: &Knowledge) -> String {
        let who = if current.by_ai {
            "the AI, kept by you"
        } else {
            "you"
        };
        format!(
            "Changed {} by {who}",
            units::ago(now(), seconds(current.at))
        )
    }

    fn facts_card(
        &self,
        ready: &Ready,
        facts: &Facts,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let status = ready.current.as_ref().map_or_else(String::new, |current| {
            let most = facts::render(&self.name, facts, &facts::Touch::All);
            format!(
                "{} · {} at most",
                Self::who(current),
                tokens_words(knowledge::tokens(&most))
            )
        });
        card(palette)
            .child(self.status_row(ready, status, palette, cx))
            .child(self.sheet(facts, palette))
    }

    /// A text written before facts existed: shown as it was, with a way to
    /// turn it into facts.
    fn prose_card(&self, ready: &Ready, palette: &Palette, cx: &Context<Self>) -> Div {
        let status = ready.current.as_ref().map_or_else(String::new, |current| {
            format!(
                "{} · {}",
                Self::who(current),
                tokens_words(knowledge::tokens(&current.text))
            )
        });
        div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(
                bar(palette, palette.chip, palette.accent)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(S1))
                            .child(div().semibold().child("Written before knowledge became facts"))
                            .child(div().small().child(
                                "Questions still get this text whole. As facts, each goes only with the questions that touch its columns, and is checked against the table.",
                            )),
                    )
                    .child(
                        Button::new("knowledge-convert", "Turn into facts with AI…")
                            .kind(Kind::Primary)
                            .small()
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| view.choose_draft(cx))),
                    )
                    .child(
                        Button::new("knowledge-fill", "Fill in yourself")
                            .small()
                            .disabled(self.table.is_none())
                            .render(palette)
                            .on_click(cx.listener(|view, _, window, cx| view.edit(window, cx))),
                    ),
            )
            .child(
                card(palette)
                    .child(self.status_row(ready, status, palette, cx))
                    .child(div().p(px(S4)).child(markdown::view(self.text(), 0, palette))),
            )
    }

    fn empty_card(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let has = self.table.as_ref().map_or_else(String::new, |table| {
            format!(
                "Without it, the AI has the names and types of its {} columns, its keys and the database's own comments.",
                table.columns.len()
            )
        });
        card(palette)
            .p(px(S6))
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(
                div()
                    .semibold()
                    .child(format!("Nothing described about {} yet", self.name.table)),
            )
            .child(div().text_color(rgb(palette.muted)).child(
                "A few fields go a long way: what a row is, what to leave out, what each unclear column means and in what unit, and what to watch out for. They go with every question that needs this table.",
            ))
            .child(div().small().text_color(rgb(palette.muted)).child(has))
            .child(
                div()
                    .flex()
                    .gap(px(S2))
                    .child(
                        Button::new("knowledge-draft", "Fill in with AI…")
                            .kind(Kind::Primary)
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| view.choose_draft(cx))),
                    )
                    .child(
                        Button::new("knowledge-write", "Fill in yourself")
                            .disabled(self.table.is_none())
                            .render(palette)
                            .on_click(cx.listener(|view, _, window, cx| view.edit(window, cx))),
                    ),
            )
    }

    /// The table changed since the text was kept: for facts, only those
    /// naming a column it lost are out of date, offered to move or drop.
    fn stale_bar(&self, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let change = self.changed()?;
        let (dropped, added): (&[Box<str>], &[Box<str>]) = match &change {
            Change::Altered { dropped, added, .. } => (dropped, added),
            Change::Added(_) | Change::Dropped(_) => (&[], &[]),
        };
        let gone = match (self.facts(), self.table.as_ref()) {
            (Some(facts), Some(table)) => facts.gone_columns(table),
            _ => Vec::new(),
        };
        let facts = self.facts().is_some();
        let title = match (facts, gone.len()) {
            (true, 0) => "The table changed; the facts still fit".to_owned(),
            (true, _) => format!(
                "▲ Facts name {} the table no longer has",
                if gone.len() == 1 {
                    format!("a column, {},", gone.join(""))
                } else {
                    format!("columns {}", gone.join(", "))
                }
            ),
            (false, _) => "The table changed after this was written".to_owned(),
        };
        let under = match (facts, gone.is_empty()) {
            (true, true) => "Say they're still right to stop this showing.",
            (true, false) => {
                "Until you move or remove them, those facts aren't sent; every other fact still is."
            }
            (false, _) => "Questions still get this text, with a note that it is out of date.",
        };
        let rename = sheet::renamed_to(&gone, dropped, added);
        let bar = bar(palette, palette.pending, palette.warning).child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(S1))
                .child(div().semibold().child(title))
                .child(div().small().child(format!("{change}.")))
                .child(div().small().text_color(rgb(palette.muted)).child(under)),
        );
        let bar = match rename {
            Some((from, to)) => {
                // The button's own copies of the two names.
                let (from_name, to_name) = (from.to_string(), to.to_owned());
                bar.child(
                    Button::new("knowledge-move", format!("Move them to {to}"))
                        .kind(Kind::Primary)
                        .small()
                        .render(palette)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.move_facts(&from_name, &to_name, cx);
                        })),
                )
            }
            None => bar,
        };
        Some(if facts && !gone.is_empty() {
            bar.child(
                Button::new("knowledge-drop-gone", "Remove them")
                    .small()
                    .render(palette)
                    .on_click(cx.listener(|view, _, _, cx| view.drop_gone(cx))),
            )
        } else {
            bar.child(
                Button::new("knowledge-still-right", "It's still right")
                    .small()
                    .render(palette)
                    .on_click(cx.listener(|view, _, _, cx| view.still_right(cx))),
            )
        })
    }

    fn proposal_bar(
        &self,
        proposal: &Proposal,
        changes: usize,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let kept = self.kept.iter().filter(|kept| **kept).count();
        let title = match changes {
            1 => "The AI proposes a change".to_owned(),
            n => format!("The AI proposes {n} changes"),
        };
        let keep = if kept == changes {
            "Keep".to_owned()
        } else {
            format!("Keep {kept} of {changes}")
        };
        bar(palette, palette.chip, palette.accent)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().semibold().child(title))
                    .child(
                        div()
                            .small()
                            .text_color(rgb(palette.muted))
                            .child(proposal.why.to_string()),
                    ),
            )
            .child(
                Button::new("knowledge-keep", keep)
                    .kind(Kind::Primary)
                    .small()
                    .keys("⌘↵")
                    .render(palette)
                    .on_click(cx.listener(|view, _, _, cx| view.keep(cx))),
            )
            .child(
                Button::new("knowledge-undo", "Undo")
                    .small()
                    .keys("esc")
                    .render(palette)
                    .on_click(cx.listener(|view, _, _, cx| view.undo_all(cx))),
            )
    }

    fn version_card(&self, history: &History, palette: &Palette, cx: &Context<Self>) -> Div {
        let Some(version) = history.versions.get(history.picked) else {
            return div();
        };
        let today = self.text();
        let newest = history.picked == 0;
        // From today's text to the version: green is what bringing it back
        // adds, struck what it takes away.
        let body = match (facts_of(today), facts_of(&version.text)) {
            (Some(now), Some(then)) => {
                Self::changes_card(&facts::changes(&now, &then), None, palette, cx)
            }
            _ => prose_diff(&knowledge::diff(today, &version.text), None, palette),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(
                bar(palette, palette.work, palette.border)
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .child(div().semibold().child(format!(
                                "The version from {}",
                                units::ago(now(), seconds(version.at))
                            )))
                            .child(div().small().text_color(rgb(palette.muted)).child(if newest {
                                "Today's facts."
                            } else {
                                "Against today's: green is what bringing it back adds, struck what it takes away."
                            })),
                    )
                    .when(!newest, |d| {
                        d.child(
                            Button::new("knowledge-bring-back", "Bring this version back")
                                .small()
                                .render(palette)
                                .on_click(cx.listener(|view, _, _, cx| view.bring_back(cx))),
                        )
                    })
                    .child(
                        Button::new("knowledge-close-history", "Close")
                            .kind(Kind::Quiet)
                            .small()
                            .keys("esc")
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| view.cancel(cx))),
                    ),
            )
            .child(body)
    }

    fn aside(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let side = div().flex_none().w(px(280.)).flex().flex_col().gap(px(S4));
        if let Some(history) = &self.history {
            return side.child(Self::versions_card(history, palette, cx));
        }
        let text = self.text();
        if text.trim().is_empty() {
            return side.child(helps(palette));
        }
        let (most, always) = match self.facts() {
            Some(facts) => (
                knowledge::tokens(&facts::render(&self.name, facts, &facts::Touch::All)),
                knowledge::tokens(&facts::render(
                    &self.name,
                    facts,
                    &facts::Touch::Columns(Vec::new()),
                )),
            ),
            None => (knowledge::tokens(text), knowledge::tokens(text)),
        };
        let share = f32::from(u16::try_from(most.min(KNOWLEDGE_TOKENS)).unwrap_or(u16::MAX))
            / f32::from(u16::try_from(KNOWLEDGE_TOKENS).unwrap_or(u16::MAX));
        let uses = if self.facts().is_some() {
            format!(
                "When a question needs {}: what a row is, what to leave out and the warnings always ({}); a column's facts only when the question touches the column.",
                self.name.table,
                tokens_words(always)
            )
        } else {
            format!(
                "Sent whole with any question that needs {}.",
                self.name.table
            )
        };
        side.child(self.note_card(palette, cx))
            .children(self.environments_card(palette))
            .child(
                card(palette)
                    .p(px(S4))
                    .flex()
                    .flex_col()
                    .gap(px(S2))
                    .child(div().semibold().child("How the AI uses it"))
                    .child(div().small().child(uses))
                    .child(
                        div().h(px(6.)).rounded(px(3.)).bg(rgb(palette.line)).child(
                            div()
                                .h_full()
                                .w(gpui::relative(share))
                                .rounded(px(3.))
                                .bg(rgb(palette.accent)),
                        ),
                    )
                    .child(div().small().text_color(rgb(palette.muted)).child(format!(
                        "{} at most, of the {} k tokens one table may send.",
                        tokens_words(most),
                        KNOWLEDGE_TOKENS / 1_000
                    ))),
            )
    }

    /// "Tell the AI something": a sentence the AI turns into facts, each
    /// kept or undone.
    fn note_card(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let working = matches!(self.drafting, Some(Drafting::Working { .. }));
        let empty = self.note.read(cx).text().trim().is_empty();
        card(palette)
            .p(px(S4))
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(div().semibold().child("Tell the AI something"))
            .child(div().small().text_color(rgb(palette.muted)).child(
                "A sentence is enough. The AI turns it into facts, new or changed, each kept or undone by you.",
            ))
            // An entity handle is a cheap reference.
            .child(self.note.clone())
            .child(
                div().flex().child(
                    Button::new("knowledge-note", if working { "Working…" } else { "Turn into facts" })
                        .small()
                        .disabled(working || empty)
                        .render(palette)
                        .on_click(cx.listener(|view, _, _, cx| view.turn_note(cx))),
                ),
            )
    }
    /// How each of the database's other environments has the table,
    /// against the columns the text was written for.
    fn environments_card(&self, palette: &Palette) -> Option<Div> {
        let elsewhere = &self.ready()?.elsewhere;
        if elsewhere.is_empty() {
            return None;
        }
        let shape = self.written_shape();
        let rows = elsewhere.iter().map(|there| {
            let (status, color) = match (&there.table, shape.as_deref()) {
                _ if !there.read => ("Not opened there yet".to_owned(), palette.muted),
                (None, _) => ("No such table there".to_owned(), palette.muted),
                (Some(_), None) => ("Has the table".to_owned(), palette.muted),
                (Some(table), Some(shape)) => match knowledge::since(shape, table) {
                    None => ("Same columns as the facts".to_owned(), palette.muted),
                    Some(change) if there.ahead => {
                        (format!("On its way: {change}"), palette.warning)
                    }
                    Some(change) => (format!("Differs: {change}"), palette.warning),
                },
            };
            div()
                .flex()
                .items_start()
                .gap(px(S2))
                .child(
                    div()
                        .pt(px(5.))
                        .child(dot(palette.hue(there.environment.hue), 8.)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .small()
                                .semibold()
                                .child(there.environment.name.to_string()),
                        )
                        .child(div().small().text_color(rgb(color)).child(status)),
                )
        });
        Some(
            card(palette)
                .p(px(S4))
                .flex()
                .flex_col()
                .gap(px(S2))
                .child(div().semibold().child("Across environments"))
                .child(div().small().text_color(rgb(palette.muted)).child(
                    "One set of facts for the whole database. Each environment's columns, as last read there.",
                ))
                .children(rows),
        )
    }

    fn versions_card(history: &History, palette: &Palette, cx: &Context<Self>) -> Div {
        card(palette)
            .p(px(S2))
            .flex()
            .flex_col()
            .child(div().semibold().px(px(S2)).py(px(S1)).child("Versions"))
            .children(history.versions.iter().enumerate().map(|(at, version)| {
                let picked = at == history.picked;
                let who = match (at, version.by_ai) {
                    (0, _) => "Today's facts".to_owned(),
                    (_, true) => format!("{} (the AI's, kept by you)", version.what),
                    (_, false) => version.what.to_string(),
                };
                div()
                    .id(("knowledge-version", at))
                    .flex()
                    .flex_col()
                    .px(px(S2))
                    .py(px(S1 + 2.))
                    .rounded(px(RADIUS))
                    .cursor_pointer()
                    .when(picked, |d| d.bg(rgb(palette.selection)))
                    .when(!picked, |d| d.hover(|s| s.bg(rgb(palette.hover))))
                    .child(div().small().child(who))
                    .child(
                        div()
                            .small()
                            .text_color(rgb(palette.muted))
                            .child(units::ago(now(), seconds(version.at))),
                    )
                    .on_click(cx.listener(move |view, _, _, cx| view.pick(at, cx)))
            }))
            .child(
                div()
                    .small()
                    .px(px(S2))
                    .py(px(S1))
                    .text_color(rgb(palette.muted))
                    .child("Every change is kept. Bringing one back adds a new version."),
            )
    }
}

/// What helps the AI most, for a table with nothing written yet.
fn helps(palette: &Palette) -> Div {
    let tips = [
        (
            "What one row is.",
            "Getting the grain right stops most wrong counts.",
        ),
        ("What to leave out:", "test rows, soft deletes, old data."),
        ("Units and time zones", "for money and time columns."),
        ("What codes mean:", "status, type, kind."),
        ("How it joins", "where there is no foreign key."),
    ];
    card(palette)
        .p(px(S4))
        .flex()
        .flex_col()
        .gap(px(S2))
        .child(div().semibold().child("What helps the AI most"))
        .children(tips.iter().map(|(lead, rest)| {
            div()
                .small()
                .child(markdown::prose(&format!("**{lead}** {rest}"), palette))
        }))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use gpui::TestAppContext;
    use sequelizer_context::{Column, Name, Table};
    use sequelizer_engine::AiAccess;

    use super::{KnowledgeScope, KnowledgeView};
    use crate::local::Local;
    use crate::theme::Appearance;

    /// The Atlas's Edit pressed as a table opens, before its facts are
    /// read: the form waits for them instead of opening on nothing (a
    /// form kept then would have written over the facts it never saw).
    #[gpui::test]
    fn the_form_asked_for_before_the_facts_are_read_opens_once_they_are(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| cx.set_global(Local::start(None).unwrap()));
        let name = Name::new("shop", "orders");
        let scope = KnowledgeScope {
            key: ("db".into(), "shop".into()),
            group: None,
            environment: None,
            access: AiAccess::SuggestOnly,
        };
        let (view, cx) = cx.add_window_view(|_, cx| {
            let mut view = KnowledgeView::new(scope, name.clone(), Appearance::default(), cx);
            let table = Table::new(name, vec![Column::new("status", "text")]);
            view.set_catalog_table(&table, cx);
            view.open_facts_form(cx);
            view
        });
        assert!(view.read_with(cx, |v, _| v.ready().is_none() && v.form.is_none()));
        let started = Instant::now();
        while view.read_with(cx, |v, _| v.ready().is_none()) {
            assert!(started.elapsed() < Duration::from_secs(10), "never read");
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(view.read_with(cx, |v, _| v.form.is_some()));
    }

    /// Work's "Known: x of y columns" counts as the Atlas does: a key
    /// needs nothing said of it, so it is known with nothing written.
    #[gpui::test]
    fn a_key_counts_as_known_as_the_atlas_counts_it(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| cx.set_global(Local::start(None).unwrap()));
        let name = Name::new("shop", "orders");
        let scope = KnowledgeScope {
            key: ("db".into(), "shop".into()),
            group: None,
            environment: None,
            access: AiAccess::SuggestOnly,
        };
        let (view, cx) = cx.add_window_view(|_, cx| {
            let mut view = KnowledgeView::new(scope, name.clone(), Appearance::default(), cx);
            let table = Table::new(
                name,
                vec![Column::new("id", "bigint"), Column::new("status", "text")],
            );
            view.set_catalog_table(&table, cx);
            view
        });
        let started = Instant::now();
        while view.read_with(cx, |v, _| v.ready().is_none()) {
            assert!(started.elapsed() < Duration::from_secs(10), "never read");
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(view.read_with(cx, |v, _| v.known_columns()), Some((1, 2)));
    }
}
