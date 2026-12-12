//! A table's Knowledge tab: the one text people (and the AI, with their
//! say) keep about the table, which goes with every question that needs
//! it. Read it, edit it, see each version and bring one back, and keep or
//! undo a change the AI proposes, a change at a time. When the table's
//! columns changed since the text was written it says what changed.
//!
//! Everything here is Sequelizer's own file: nothing is read from the
//! database to show it.

use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, KeyBinding,
    ParentElement, Render, SharedString, Styled, Subscription, Task, Window, actions, div,
    prelude::*, px, rgb,
};
use sequelizer_context::knowledge::{self, Diff, KNOWLEDGE_TOKENS, Line};
use sequelizer_context::{Change, Column, Name, Table};
use sequelizer_engine::TableDetails;
use sequelizer_engine::{AiAccess, Protection};
use sequelizer_store::{
    ConnectionAi, Elsewhere, Environment, Knowledge, Proposal, Scope, Store, Write,
};

use crate::field::FieldEvent;
use crate::local::Local;
use crate::markdown;
use crate::textarea::TextArea;
use crate::theme::size::{RADIUS, S1, S2, S3, S4, S6};
use crate::theme::ty::Type;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind, dot};
use crate::units;

mod draft;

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

/// The headings a new text starts with: what helps the AI most.
const OUTLINE: &str = "## What it is\n\n\n## Columns\n\n\n## Watch out for\n\n\n## How we count\n";

/// What the tab has read from the store.
enum Read {
    Reading,
    /// The store couldn't be read; the reason.
    Failed(SharedString),
    Ready(Box<Ready>),
}

struct Ready {
    current: Option<Knowledge>,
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

/// "Draft with AI", from the card before anything is sent to the answer.
#[derive(Debug, Clone, PartialEq)]
enum Drafting {
    /// The card: what will be read, and where from.
    Choosing {
        values: bool,
    },
    Working {
        values: bool,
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

pub struct KnowledgeView {
    appearance: Appearance,
    focus: FocusHandle,
    /// Where the text is kept, and the database's other environments.
    scope: KnowledgeScope,
    name: Name,
    /// The table's columns, once its details are read: to say what
    /// changed since the text was written, and what it doesn't mention.
    table: Option<Table>,
    read: Read,
    editor: Entity<TextArea>,
    editing: bool,
    history: Option<History>,
    /// For the waiting proposal: which of its changes are kept.
    kept: Vec<bool>,
    /// A write the person asked for failed: why.
    failed: Option<SharedString>,
    drafting: Option<Drafting>,
    reading: Option<Task<()>>,
    _editor_events: Subscription,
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
    /// Draft the text with the AI: see [`KnowledgeView::draft_ask`].
    Draft,
}

impl EventEmitter<KnowledgeEvent> for KnowledgeView {}

/// The diff from the text kept to the one proposed.
fn diff_of<'a>(current: Option<&'a Knowledge>, proposal: &'a Proposal) -> Diff<'a> {
    knowledge::diff(current.map_or("", |c| &c.text), &proposal.text)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn seconds(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// A text's size as people read it: "1.1 k tokens".
fn size(text: &str) -> String {
    let tokens = u64::try_from(knowledge::tokens(text)).unwrap_or(u64::MAX);
    format!("{} tokens", units::compact(tokens))
}

impl KnowledgeView {
    pub fn new(
        scope: KnowledgeScope,
        name: Name,
        appearance: Appearance,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = cx.new(|cx| {
            TextArea::new("", cx)
                .with_appearance(appearance)
                .with_rows(16., 36.)
                .with_enter_newline()
        });
        let events = cx.subscribe(&editor, |_, _, event: &FieldEvent, cx| {
            if *event == FieldEvent::Changed {
                cx.notify();
            }
        });
        let mut view = Self {
            appearance,
            focus: cx.focus_handle(),
            scope,
            name,
            table: None,
            read: Read::Reading,
            editor,
            editing: false,
            history: None,
            kept: Vec::new(),
            failed: None,
            drafting: None,
            reading: None,
            _editor_events: events,
        };
        view.load(cx);
        view
    }

    pub fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        self.editor
            .update(cx, |editor, cx| editor.set_appearance(appearance, cx));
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
        // SEQUELIZER_DEV_DRAFT=1: the draft card, once the columns are
        // read; `catalog!` or `values!` presses Draft from that source. For
        // development, never in normal use.
        if let (true, Ok(given)) = (first, std::env::var("SEQUELIZER_DEV_DRAFT")) {
            self.choose_draft(cx);
            match given.as_str() {
                "catalog!" => self.start_draft(false, cx),
                "values!" => self.start_draft(true, cx),
                _ => {}
            }
        }
        cx.notify();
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
            Ok::<_, sequelizer_store::Error>(Ready {
                current: store.knowledge(scope, Some(name))?,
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
                            vec![true; diff_of(ready.current.as_ref(), p).changes]
                        });
                        Read::Ready(Box::new(ready))
                    }
                    Some(Err(error)) => Read::Failed(error.to_string().into()),
                    None => Read::Failed("Sequelizer's own file isn't open.".into()),
                };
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
            let write = Write {
                text: &text,
                shape: shape.as_deref(),
                by_ai,
                what: &what,
                at: SystemTime::now(),
            };
            store.write_knowledge(scope, Some(name), write)
        });
        cx.spawn(async move |view, cx| {
            let wrote = writing.await;
            view.update(cx, |view, cx| {
                view.failed = match wrote {
                    Some(Ok(_)) => None,
                    Some(Err(error)) => Some(error.to_string().into()),
                    None => Some("Sequelizer's own file isn't open.".into()),
                };
                view.editing = false;
                view.history = None;
                view.load(cx);
                cx.emit(KnowledgeEvent::Changed);
            })
            .ok();
        })
        .detach();
    }

    fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = match self.text() {
            "" => OUTLINE.to_owned(),
            // The editor takes its own copy to change.
            text => text.to_owned(),
        };
        self.editor
            .update(cx, |editor, cx| editor.set_text(&text, cx));
        self.editing = true;
        self.history = None;
        window.focus(&self.editor.focus_handle(cx), cx);
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if !self.editing {
            return;
        }
        // Copied out of the editor, to the store's thread.
        let text = self.editor.read(cx).text().trim_end().to_owned();
        if text == self.text() || text == OUTLINE.trim_end() {
            self.editing = false;
            cx.notify();
            return;
        }
        self.write(text, "You edited it".to_owned(), false, cx);
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.editing {
            self.editing = false;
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

    fn open_history(&self, cx: &Context<Self>) {
        let asking = self.ask(cx, |store, scope, name| {
            store.knowledge_versions(scope, Some(name))
        });
        cx.spawn(async move |view, cx| {
            let versions = asking.await.and_then(Result::ok).unwrap_or_default();
            view.update(cx, |view, cx| {
                view.editing = false;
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
        let diff = diff_of(ready.current.as_ref(), proposal);
        let kept = self.kept.iter().filter(|kept| **kept).count();
        if kept == 0 {
            self.undo_all(cx);
            return;
        }
        let text = diff.apply(&self.kept);
        let what = if kept == diff.changes {
            format!("You kept the AI's changes: {}", proposal.why)
        } else {
            format!(
                "You kept {kept} of the AI's {} changes: {}",
                diff.changes, proposal.why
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
                .child("Reading what's written…"),
            Read::Failed(why) => div().text_color(rgb(palette.danger)).child(format!(
                "What's written about this table couldn't be read: {why}"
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
            .child(div().flex_1().min_w_0().max_w(px(820.)).child(main))
            .children(matches!(self.read, Read::Ready(_)).then(|| self.aside(palette, cx)))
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

/// A bar over the text: a proposal waiting, the table changed, a version
/// shown.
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
            .child(
                div().small().text_color(rgb(palette.muted)).child(
                    "The text matches this environment. Update it when the change lands here.",
                ),
            ),
    )
}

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

/// One line of a text as its markdown draws it.
fn line_view(line: &str, palette: &Palette) -> Div {
    match sequelizer_context::blocks(line).first() {
        Some(block) => markdown::block_view(block, palette),
        // A blank line keeps its height.
        None => div().h(px(S3)),
    }
}

/// A diff's line: its sign in a narrow column, the line drawn as the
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
        if self.editing {
            return column.child(self.editor_card(palette, cx));
        }
        if let Some(proposal) = &ready.proposal {
            return column
                .child(self.proposal_bar(ready, proposal, palette, cx))
                .child(self.proposal_card(ready, proposal, palette, cx));
        }
        if let Some(history) = &self.history {
            return column.child(self.version_card(history, palette, cx));
        }
        if let Some(drafting) = &self.drafting {
            return column.child(self.draft_card(drafting, ready, palette, cx));
        }
        let column = column
            .children(
                self.changed()
                    .map(|change| self.stale_bar(&change, palette, cx)),
            )
            .children(
                self.on_its_way()
                    .map(|(there, change)| on_its_way_bar(there, &change, palette)),
            );
        if self.text().trim().is_empty() {
            return column.child(self.empty_card(palette, cx));
        }
        column.child(self.text_card(ready, palette, cx))
    }

    fn text_card(&self, ready: &Ready, palette: &Palette, cx: &Context<Self>) -> Div {
        let status = ready.current.as_ref().map_or_else(String::new, |current| {
            let who = if current.by_ai {
                "the AI, kept by you"
            } else {
                "you"
            };
            format!(
                "Changed {} by {who} · {}",
                units::ago(now(), seconds(current.at)),
                size(&current.text)
            )
        });
        card(palette)
            .child(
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
                        Button::new("knowledge-improve", "Improve with AI…")
                            .small()
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| view.choose_draft(cx))),
                    )
                    .child(
                        Button::new("knowledge-edit", "Edit")
                            .small()
                            .render(palette)
                            .on_click(cx.listener(|view, _, window, cx| view.edit(window, cx))),
                    ),
            )
            .child(
                div()
                    .p(px(S4))
                    .child(markdown::view(self.text(), 0, palette)),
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
                    .child(format!("Nothing written about {} yet", self.name.table)),
            )
            .child(div().text_color(rgb(palette.muted)).child(
                "What you write here goes with every question that needs this table: what a row is, what the columns mean, what to leave out.",
            ))
            .child(div().small().text_color(rgb(palette.muted)).child(has))
            .child(
                div()
                    .flex()
                    .gap(px(S2))
                    .child(
                        Button::new("knowledge-draft", "Draft with AI…")
                            .kind(Kind::Primary)
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| view.choose_draft(cx))),
                    )
                    .child(
                        Button::new("knowledge-write", "Write it yourself")
                            .render(palette)
                            .on_click(cx.listener(|view, _, window, cx| view.edit(window, cx))),
                    ),
            )
    }

    fn editor_card(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let written = self.editor.read(cx).text();
        let tokens = knowledge::tokens(written);
        let over = tokens > KNOWLEDGE_TOKENS;
        card(palette)
            .border_color(rgb(palette.focus))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .px(px(S4))
                    .py(px(S2))
                    .border_b_1()
                    .border_color(rgb(palette.line))
                    .child(div().semibold().child("Editing"))
                    .child(div().flex_1().small().text_color(rgb(palette.muted)).child(
                        "Plain text: ## starts a heading, - a list item.",
                    ))
                    .child(
                        Button::new("knowledge-cancel", "Cancel")
                            .kind(Kind::Quiet)
                            .small()
                            .keys("esc")
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| view.cancel(cx))),
                    )
                    .child(
                        Button::new("knowledge-save", "Save")
                            .kind(Kind::Primary)
                            .small()
                            .keys("⌘S")
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| view.save(cx))),
                    ),
            )
            .child(div().px(px(S4)).py(px(S3)).child(self.editor.clone()))
            .child(
                div()
                    .flex()
                    .px(px(S4))
                    .py(px(S2))
                    .border_t_1()
                    .border_color(rgb(palette.line))
                    .small()
                    .text_color(rgb(if over { palette.warning } else { palette.muted }))
                    .child(div().flex_1().child(if over {
                        format!("{} of {KNOWLEDGE_TOKENS} tokens: questions get the first {KNOWLEDGE_TOKENS}", units::grouped(u64::try_from(tokens).unwrap_or(u64::MAX)))
                    } else {
                        format!("{} of {KNOWLEDGE_TOKENS} tokens", units::grouped(u64::try_from(tokens).unwrap_or(u64::MAX)))
                    }))
                    .child("Saved as a new version; the old one stays in History."),
            )
    }

    fn stale_bar(&self, change: &Change, palette: &Palette, cx: &Context<Self>) -> Div {
        let gone: &[Box<str>] = match change {
            Change::Altered { dropped, .. } => dropped,
            Change::Added(_) | Change::Dropped(_) => &[],
        };
        let naming = knowledge::naming(self.text(), gone).len();
        let lines = match naming {
            0 => String::new(),
            1 => " One line names a column that is gone.".to_owned(),
            n => format!(" {n} lines name columns that are gone."),
        };
        bar(palette, palette.pending, palette.warning)
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(
                        div()
                            .semibold()
                            .child("The table changed after this was written"),
                    )
                    .child(div().small().child(format!("{change}.{lines}")))
                    .child(div().small().text_color(rgb(palette.muted)).child(
                        "Questions still get this text, with a note that it is out of date.",
                    )),
            )
            .child(
                Button::new("knowledge-still-right", "It's still right")
                    .small()
                    .render(palette)
                    .on_click(cx.listener(|view, _, _, cx| view.still_right(cx))),
            )
            .child(
                Button::new("knowledge-fix", "Edit")
                    .small()
                    .render(palette)
                    .on_click(cx.listener(|view, _, window, cx| view.edit(window, cx))),
            )
    }

    fn proposal_bar(
        &self,
        ready: &Ready,
        proposal: &Proposal,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let changes = diff_of(ready.current.as_ref(), proposal).changes;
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

    fn proposal_card(
        &self,
        ready: &Ready,
        proposal: &Proposal,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let diff = diff_of(ready.current.as_ref(), proposal);
        let mut shown = Vec::new();
        let rows = diff.lines.iter().map(|line| match *line {
            Line::Same(text) => line_view(text, palette).px(px(S2) + px(12.) + px(S2)),
            Line::Removed(text, change) | Line::Added(text, change) => {
                let added = matches!(line, Line::Added(..));
                let undone = !self.kept.get(change).copied().unwrap_or(true);
                let row = diff_line(if added { "+" } else { "−" }, text, added, undone, palette);
                if shown.contains(&change) {
                    return row;
                }
                // A change's first line carries its own keep or undo.
                shown.push(change);
                row.child(
                    Button::new(
                        ("knowledge-toggle", change),
                        if undone { "Keep this" } else { "Undo this" },
                    )
                    .kind(Kind::Quiet)
                    .small()
                    .render(palette)
                    .on_click(cx.listener(move |view, _, _, cx| view.toggle(change, cx))),
                )
            }
        });
        let rows: Vec<Div> = rows.collect();
        card(palette)
            .p(px(S3))
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(rows)
    }

    fn version_card(&self, history: &History, palette: &Palette, cx: &Context<Self>) -> Div {
        let Some(version) = history.versions.get(history.picked) else {
            return div();
        };
        let today = self.text();
        // From today's text to the version: green is what bringing it
        // back adds, struck what it takes away.
        let diff = knowledge::diff(today, &version.text);
        let rows: Vec<Div> = diff
            .lines
            .iter()
            .map(|line| match *line {
                Line::Same(text) => line_view(text, palette).px(px(S2) + px(12.) + px(S2)),
                Line::Removed(text, _) => diff_line("−", text, false, false, palette),
                Line::Added(text, _) => diff_line("+", text, true, false, palette),
            })
            .collect();
        let newest = history.picked == 0;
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
                                "Today's text."
                            } else {
                                "Against today's text: green is what bringing it back adds, struck what it takes away."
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
            .child(card(palette).p(px(S3)).flex().flex_col().gap(px(2.)).children(rows))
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
        let tokens = knowledge::tokens(text);
        let share = f32::from(u16::try_from(tokens.min(KNOWLEDGE_TOKENS)).unwrap_or(u16::MAX))
            / f32::from(u16::try_from(KNOWLEDGE_TOKENS).unwrap_or(u16::MAX));
        let unmentioned = self
            .table
            .as_ref()
            .map_or_default(|table| knowledge::unmentioned(text, table));
        side.children(self.environments_card(palette))
            .child(
                card(palette)
                    .p(px(S4))
                    .flex()
                    .flex_col()
                    .gap(px(S2))
                    .child(div().semibold().child("How the AI uses it"))
                    .child(div().small().child(format!(
                        "Sent with any question that needs {}, before the catalog's facts.",
                        self.name.table
                    )))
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
                        "{} of the {} k tokens one table may send.",
                        size(text),
                        KNOWLEDGE_TOKENS / 1_000
                    ))),
            )
            .when(!unmentioned.is_empty(), |side| {
                side.child(
                    card(palette)
                        .p(px(S4))
                        .flex()
                        .flex_col()
                        .gap(px(S2))
                        .child(div().semibold().child("Not mentioned yet"))
                        .child(div().small().text_color(rgb(palette.muted)).child(
                            "Columns the text doesn't name. Fine if their names say it all.",
                        ))
                        .child(div().small().mono().child(unmentioned.join(" · "))),
                )
            })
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
                    None => ("Same columns as the text".to_owned(), palette.muted),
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
                    "One text for the whole database. Each environment's columns, as last read there.",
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
                    (0, _) => "Today's text".to_owned(),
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
        ("What the columns mean,", "with units and time zones."),
        ("What to leave out:", "test rows, soft deletes, old data."),
        ("How you count things:", "revenue, active, lost."),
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
