//! The Atlas (the boards' U1–U9): what is understood about a database,
//! shared by all its environments, in place of the list and the tabs as
//! Admin is. The rail's Atlas or ⇧⌘U opens it, on its Map.
//!
//! Its pages, listed beside the rail: the Map (how well each area is
//! understood, what answers keep guessing, what to do next), To review
//! (facts drafted, inferred, learned, out of date or failing a check, a
//! field at a time, with what each was based on), the Glossary and Rules
//! (the team's words as SQL, what every answer respects), Areas & schemas,
//! Tables (each table's facts with where each came from and where it was
//! last checked), Try a question, and History. Teach me asks a few
//! questions where answers guess most; Build context with AI drafts and
//! checks facts across a schema, as the AI's read-only session, each read
//! audited, nothing kept until reviewed.
//!
//! Everything is read from Sequelizer's own file and worked out on this
//! Mac (`data`); only a build or a check reads the database.

mod about;
mod build;
pub(in crate::shell) mod data;
mod glossary;
mod interview;
mod known;
mod map;
mod nav;
mod review;
mod schemas;
mod table;
mod tables;
mod trying;

use std::sync::Arc;

use gpui::{
    App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, Hsla, IntoElement,
    ParentElement, Render, SharedString, Styled, Subscription, Task, WeakEntity, Window, div,
    prelude::*, px, rgb,
};
use sequelizer_context::atlas::{Level, Source};
use sequelizer_context::{Catalog, Name};

use data::{Place, Ready};
pub(in crate::shell) use data::{note_terms, note_written};
pub(in crate::shell) use review::bind_keys;

use crate::field::{FieldEvent, TextField};
use crate::local::Local;
use crate::shell::assistant::Assistant;
use crate::theme::size::{CARD_ROW, RADIUS_SMALL, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};

/// The Atlas's pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Page {
    Map,
    Build,
    Review,
    Glossary,
    Rules,
    Areas,
    Tables,
    Table,
    Interview,
    Try,
    History,
}

impl Page {
    /// `SEQUELIZER_DEV_ATLAS`'s page.
    fn from_dev(value: &str) -> Self {
        match value {
            "build" => Self::Build,
            "review" => Self::Review,
            "glossary" => Self::Glossary,
            "rules" => Self::Rules,
            "areas" => Self::Areas,
            "tables" => Self::Tables,
            "interview" | "teach" => Self::Interview,
            "try" => Self::Try,
            "history" => Self::History,
            _ => Self::Map,
        }
    }
}

/// What the Atlas asks of the shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum AtlasEvent {
    /// Open this table in Work.
    OpenTable { schema: Box<str>, name: Box<str> },
    /// Facts changed: what the assistant knows did too.
    Changed,
    /// A table page's "Fill in with AI": the knowledge view to draft for.
    Draft(Entity<crate::shell::table::knowledge::KnowledgeView>),
}

enum Read {
    Reading {
        _task: Task<()>,
    },
    /// Boxed: far larger than the others.
    Ready(Box<Ready>),
    Failed(SharedString),
}

pub(super) struct AtlasView {
    appearance: Appearance,
    focus: FocusHandle,
    place: Place,
    /// Where a table page's knowledge is kept, and how far the AI may go.
    scope: crate::shell::table::knowledge::KnowledgeScope,
    page: Page,
    read: Read,
    /// A read under way while the last one is shown.
    reading: Option<Task<()>>,
    /// The window's assistant: a build drafts and checks through it.
    assistant: WeakEntity<Assistant>,
    /// This window's catalog, once read.
    catalog: Option<Arc<Catalog>>,
    /// The database's own facts, while their form is open.
    about: Option<about::AboutForm>,
    about_failed: Option<SharedString>,
    /// A schema's facts, while their form is open.
    schema_form: Option<schemas::SchemaForm>,
    wanted_schema: Option<Box<str>>,
    /// Try a question's question.
    trying: Entity<TextField>,
    /// The table shown on its page.
    table: Option<table::TablePage>,
    review: review::Reviewing,
    interview: Option<interview::Interview>,
    build: build::Building,
    /// Why the last thing the person asked for failed.
    failed: Option<SharedString>,
    /// `SEQUELIZER_DEV_ATLAS_PRESS`, until pressed once.
    dev_press: Option<String>,
    _events: Vec<Subscription>,
}

impl EventEmitter<AtlasEvent> for AtlasView {}

impl Focusable for AtlasView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

impl AtlasView {
    pub(super) fn new(
        place: Place,
        scope: crate::shell::table::knowledge::KnowledgeScope,
        catalog: Option<Arc<Catalog>>,
        assistant: WeakEntity<Assistant>,
        appearance: Appearance,
        cx: &mut Context<Self>,
    ) -> Self {
        // SEQUELIZER_DEV_TRY=<question> types it into Try a question.
        let asked = std::env::var("SEQUELIZER_DEV_TRY").unwrap_or_default();
        let trying = cx.new(|cx| {
            TextField::new(&asked, cx)
                .with_placeholder("revenue from refunded orders last month by country")
                .with_appearance(appearance)
        });
        let events = vec![cx.subscribe(&trying, |_, _, event: &FieldEvent, cx| {
            if *event == FieldEvent::Changed {
                cx.notify();
            }
        })];
        let page = std::env::var("SEQUELIZER_DEV_ATLAS").map_or(Page::Map, |p| Page::from_dev(&p));
        let mut view = Self {
            appearance,
            focus: cx.focus_handle(),
            place,
            scope,
            page,
            read: Read::Failed("Not read yet.".into()),
            reading: None,
            assistant,
            catalog,
            about: None,
            about_failed: None,
            schema_form: None,
            wanted_schema: None,
            trying,
            table: None,
            review: review::Reviewing::default(),
            interview: None,
            build: build::Building::default(),
            failed: None,
            dev_press: std::env::var("SEQUELIZER_DEV_ATLAS_PRESS").ok(),
            _events: events,
        };
        view.load(cx);
        view
    }

    pub(super) fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        self.trying
            .update(cx, |field, cx| field.set_appearance(appearance, cx));
        if let Some(table) = &self.table {
            table
                .knowledge
                .update(cx, |view, cx| view.set_appearance(appearance, cx));
        }
        if let Some(interview) = &self.interview {
            interview
                .said
                .update(cx, |field, cx| field.set_appearance(appearance, cx));
        }
        cx.notify();
    }

    /// The window's catalog was read (again): worked out anew from it.
    pub(super) fn set_catalog(&mut self, catalog: Arc<Catalog>, cx: &Context<Self>) {
        self.catalog = Some(catalog);
        self.load(cx);
    }

    /// Shows `page`.
    /// Whether AI is on for this window's connection.
    fn ai_on(&self, cx: &App) -> bool {
        crate::ai_switch::on(self.scope.connection, cx)
    }

    /// AI was turned off here: a build under way stops, keeping what it
    /// drafted, and the AI's own pages give way to the Map.
    pub(super) fn turned_off(&mut self, cx: &mut Context<Self>) {
        self.stop(cx);
        if matches!(self.page, Page::Build | Page::Try) {
            self.page = Page::Map;
        }
        cx.notify();
    }

    pub(super) fn show(&mut self, page: Page, cx: &mut Context<Self>) {
        if matches!(page, Page::Build | Page::Try) && !self.ai_on(cx) {
            return;
        }
        self.page = page;
        self.failed = None;
        if page == Page::Build {
            self.ready_confirm(cx);
        }
        cx.notify();
    }

    /// What the page shows, for the assistant's tray.
    pub(super) fn where_text(&self) -> String {
        let page = match self.page {
            Page::Map => "Map",
            Page::Build => "Build context with AI",
            Page::Review => "To review",
            Page::Glossary => "Glossary",
            Page::Rules => "Rules",
            Page::Areas => "Areas and schemas",
            Page::Tables => "Tables",
            Page::Table => {
                return self.table.as_ref().map_or_else(
                    || "Atlas › Table".to_owned(),
                    |t| format!("Atlas › {}", t.name),
                );
            }
            Page::Interview => "Teach me",
            Page::Try => "Try a question",
            Page::History => "History",
        };
        format!("Atlas › {page}")
    }

    fn ready(&self) -> Option<&Ready> {
        match &self.read {
            Read::Ready(ready) => Some(ready),
            Read::Reading { .. } | Read::Failed(_) => None,
        }
    }

    /// Reads it all again: on opening, after a catalog is read, after
    /// any change.
    pub(super) fn load(&mut self, cx: &Context<Self>) {
        let Some(local) = cx.try_global::<Local>() else {
            self.read = Read::Failed("Sequelizer's own file isn't open.".into());
            return;
        };
        // The job's own copies: where to read, and the catalog's handle.
        let place = self.place.clone();
        let catalog = self.catalog.as_ref().map(Arc::clone);
        let asking = local.ask(move |store| data::read(store, &place, catalog));
        let task = cx.spawn(async move |view, cx| {
            let read = asking.await;
            view.update(cx, |view, cx| {
                view.read = match read {
                    Some(Ok(ready)) => Read::Ready(Box::new(ready)),
                    Some(Err(error)) => Read::Failed(error.to_string().into()),
                    None => Read::Failed("Sequelizer's own file isn't open.".into()),
                };
                view.arrived(cx);
                cx.notify();
            })
            .ok();
        });
        // What was shown stays until the new read comes: no flash.
        if matches!(self.read, Read::Ready(_)) {
            self.reading = Some(task);
        } else {
            self.read = Read::Reading { _task: task };
        }
    }

    /// A read came in: anything waiting on it goes on.
    fn arrived(&mut self, cx: &mut Context<Self>) {
        self.reading = None;
        self.settle_review();
        if let Some(name) = std::env::var("SEQUELIZER_DEV_ATLAS_TABLE")
            .ok()
            .filter(|_| self.table.is_none())
            .and_then(|t| {
                let (schema, table) = t.split_once('.')?;
                Some(Name::new(schema, table))
            })
        {
            self.open_table(&name, cx);
        }
        if self.page == Page::Interview && self.interview.is_none() {
            self.teach(None, cx);
        }
        self.dev_press(cx);
    }

    /// For development, never in normal use: `SEQUELIZER_DEV_ATLAS_PRESS=
    /// keep|drop|skip` decides the first item To review, `yes|no` answers
    /// Teach me's first question, `start` starts the build set up: once,
    /// after the first read. Each writes the store: use a scratch one.
    fn dev_press(&mut self, cx: &mut Context<Self>) {
        let Some(press) = self.dev_press.take() else {
            return;
        };
        match press.as_str() {
            "keep" => self.decide(review::Decision::Keep, cx),
            "drop" => self.decide(review::Decision::Drop, cx),
            "skip" => self.decide(review::Decision::Skip, cx),
            "yes" => self.answer(sequelizer_context::atlas::Answer::Yes, cx),
            "no" => self.answer(sequelizer_context::atlas::Answer::No, cx),
            "start" => self.start_build(cx),
            _ => {}
        }
    }

    /// The review queue's place after a read or a change of pile.
    fn settle_review(&mut self) {
        // The fields are borrowed apart: the read, and the queue's place.
        if let Read::Ready(ready) = &self.read {
            self.review.settle(Some(ready));
        }
    }

    /// Something was kept: read it all again, and tell the shell.
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.load(cx);
        cx.emit(AtlasEvent::Changed);
    }

    /// Runs `job` on the store's thread, then `then`; a failure is said
    /// where the person is.
    fn store_job(
        &mut self,
        job: impl FnOnce(
            &mut sequelizer_store::Store,
            sequelizer_store::Scope<'_>,
        ) -> Result<(), sequelizer_store::Error>
        + Send
        + 'static,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &Context<Self>,
    ) {
        let Some(local) = cx.try_global::<Local>() else {
            self.failed = Some("Sequelizer's own file isn't open.".into());
            return;
        };
        // The job's own copy of where.
        let key = self.place.key.clone();
        let asking = local.ask(move |store| {
            job(
                store,
                sequelizer_store::Scope {
                    connection: &key.0,
                    database: &key.1,
                },
            )
        });
        cx.spawn(async move |view, cx| {
            let done = asking.await;
            view.update(cx, |view, cx| {
                match done {
                    Some(Ok(())) => {}
                    Some(Err(error)) => {
                        view.failed = Some(format!("That wasn't kept: {error}").into());
                    }
                    None => view.failed = Some("Sequelizer's own file isn't open.".into()),
                }
                then(view, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Writes to the store, then reads everything again.
    fn write(
        &mut self,
        job: impl FnOnce(
            &mut sequelizer_store::Store,
            sequelizer_store::Scope<'_>,
        ) -> Result<(), sequelizer_store::Error>
        + Send
        + 'static,
        cx: &mut Context<Self>,
    ) {
        self.store_job(job, Self::changed, cx);
        cx.notify();
    }
}

/// A card's head: its title and a note.
fn head(title: &'static str, note: &'static str, palette: &Palette) -> Div {
    div()
        .h(px(CARD_ROW + 12.))
        .px(px(S4))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(S3))
        .child(div().body().semibold().child(title))
        .child(
            div()
                .caption()
                .truncate()
                .text_color(rgb(palette.muted))
                .child(note),
        )
}

/// A colour at a share of its strength, for tints.
fn tint(color: u32, share: f32) -> Hsla {
    let hsla: Hsla = rgb(color).into();
    hsla.opacity(share)
}

/// A level's fill and ink, as the map draws it.
fn level_style(level: Level, palette: &Palette) -> (Hsla, Hsla) {
    let accent = palette.accent;
    match level {
        Level::Well => (rgb(accent).into(), rgb(palette.on_accent).into()),
        Level::Partly => (tint(accent, 0.42), rgb(palette.work_text).into()),
        Level::Guessed => (tint(accent, 0.14), rgb(palette.work_text).into()),
        Level::Unknown => (tint(palette.muted, 0.08), rgb(palette.muted).into()),
    }
}

/// Where a fact came from, as a small pill.
fn source_pill(source: Option<Source>, checked: bool, palette: &Palette) -> Div {
    let (text, color) = match (source, checked) {
        (_, true) => ("checked", palette.green),
        (Some(Source::Told) | None, false) => ("told", palette.green),
        (Some(Source::Drafted), false) => ("drafted", palette.purple),
        (Some(Source::Learned), false) => ("learned", palette.blue),
        (Some(Source::Inferred), false) => ("inferred", palette.grey),
    };
    div()
        .flex_none()
        .px(px(S1 + 2.))
        .rounded(px(RADIUS_SMALL))
        .bg(tint(color, 0.14))
        .text_color(rgb(color))
        .caption()
        .semibold()
        .child(text)
}

/// A section's heading on a page.
fn heading(title: impl Into<SharedString>, palette: &Palette) -> Div {
    div()
        .pt(px(S2))
        .caption()
        .semibold()
        .text_color(rgb(palette.muted))
        .child(title.into())
}

impl Render for AtlasView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.ready().is_some()
            && let Some(schema) = self.wanted_schema.take()
        {
            self.edit_schema(&schema, window, cx);
        }
        let palette = self.appearance.palette();
        let body = match &self.read {
            Read::Reading { .. } => Self::note("Reading what this Mac knows…", palette),
            Read::Failed(why) => Self::note(why, palette),
            Read::Ready(ready) if ready.catalog.is_none() => Self::note(
                "The catalog isn't read yet: the Atlas shows once this window's connection has listed its tables.",
                palette,
            ),
            Read::Ready(ready) => self.page_body(ready, palette, cx),
        };
        div()
            .track_focus(&self.focus)
            .key_context(if self.page == Page::Review {
                "AtlasReview"
            } else {
                "Atlas"
            })
            .on_action(cx.listener(review::Reviewing::on_keep))
            .on_action(cx.listener(review::Reviewing::on_drop))
            .on_action(cx.listener(review::Reviewing::on_skip))
            .on_action(cx.listener(review::Reviewing::on_edit))
            .size_full()
            .flex()
            .bg(rgb(palette.tabs))
            .text_color(rgb(palette.work_text))
            .body()
            .child(self.nav(palette, cx))
            .child(div().flex_1().min_w_0().h_full().child(body))
    }
}

impl AtlasView {
    fn note(text: &str, palette: &Palette) -> gpui::AnyElement {
        div()
            .p(px(24.))
            .text_color(rgb(palette.muted))
            .child(text.to_owned())
            .into_any_element()
    }

    fn page_body(&self, ready: &Ready, palette: &Palette, cx: &Context<Self>) -> gpui::AnyElement {
        match self.page {
            Page::Map => self.map(ready, palette, cx),
            Page::Build => self.build_page(ready, palette, cx),
            Page::Review => self.review_page(ready, palette, cx),
            Page::Glossary => self.glossary_page(ready, palette, cx),
            Page::Rules => self.rules_page(ready, palette, cx),
            Page::Areas => self.areas_page(ready, palette, cx),
            Page::Tables => Self::tables_page(ready, palette, cx),
            Page::Table => self.table_page(ready, palette, cx),
            Page::Interview => self.interview_page(ready, palette, cx),
            Page::Try => self.try_page(ready, palette, cx),
            Page::History => Self::history_page(ready, palette, cx),
        }
    }
}
