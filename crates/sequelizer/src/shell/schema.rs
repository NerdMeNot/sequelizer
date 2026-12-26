//! What a schema holds: a tab with its tables, what a row of each is, how
//! much of it is described and how sure that is. Read from the window's
//! one Meaning; nothing is asked of the database.

use std::cmp::Reverse;
use std::ops::Range;

use gpui::{
    App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, ParentElement,
    Render, SharedString, Stateful, Styled, Subscription, Window, div, prelude::*, px, rgb,
    uniform_list,
};
use sequelizer_context::Name;
use sequelizer_context::meaning::{Standing, every_column, overall};

use super::meaning::{Meaning, MeaningEvent, Telling, standing};
use super::{ObjectTab, Shell, Shown};
use crate::assets::Icon;
use crate::theme::size::{FLAT_ROW, ICON, PAGE, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, icon};
use crate::units;

/// The columns beside "A row is", which takes the rest.
const TABLE: f32 = 200.;
const DESCRIBED: f32 = 140.;

/// What the page asks the window to do.
pub(super) enum SchemaEvent {
    /// A table pressed: its Meaning.
    Open(Name),
    /// Its diagram.
    Diagram,
    /// Where the description under way is shown.
    ShowProgress,
}

/// One table of the schema.
struct Line {
    name: Name,
    /// What a row is, and whether anyone said so.
    row: Option<SharedString>,
    described: SharedString,
    standing: Standing,
}

pub(super) struct SchemaView {
    focus: FocusHandle,
    name: Box<str>,
    meaning: Option<(Entity<Meaning>, [Subscription; 2])>,
    /// Its own box: what is said there is about the schema.
    telling: Option<Entity<Telling>>,
    holds: Option<SharedString>,
    lines: Vec<Line>,
}

impl EventEmitter<SchemaEvent> for SchemaView {}

impl Focusable for SchemaView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

impl SchemaView {
    fn new(name: &str, cx: &Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            name: name.into(),
            meaning: None,
            telling: None,
            holds: None,
            lines: Vec::new(),
        }
    }

    pub(super) fn set_meaning(&mut self, meaning: Entity<Meaning>, cx: &mut Context<Self>) {
        let had = self.meaning.as_ref();
        if had.is_some_and(|(had, _)| *had == meaning) {
            return;
        }
        let seen = cx.observe(&meaning, |_, _, cx| cx.notify());
        let read = cx.subscribe(&meaning, |view, _, event, cx| {
            if let MeaningEvent::Read = event {
                view.read(cx);
            }
        });
        let about = Name::new(&self.name, "");
        let owner = meaning.downgrade();
        self.telling = Some(cx.new(|cx| Telling::new(owner, Some(about), cx)));
        self.meaning = Some((meaning, [seen, read]));
        self.read(cx);
    }

    /// Works its lines out of what is known, as that is read.
    fn read(&mut self, cx: &mut Context<Self>) {
        let Some((meaning, _)) = &self.meaning else {
            return;
        };
        let meaning = meaning.read(cx);
        self.holds = meaning
            .holds(&self.name)
            .map(|holds| holds.to_string().into());
        let mut tables = meaning.tables_of(&self.name);
        tables.sort_by_key(|table| Reverse((table.uses, table.row_estimate)));
        self.lines = tables
            .into_iter()
            .filter_map(|table| {
                let (table, facts, ledger) = meaning.used_here(&table.name)?;
                let columns = every_column(table, &facts, ledger);
                let said = columns
                    .iter()
                    .filter(|column| !matches!(column.standing, Standing::Nothing | Standing::Key));
                let (said, all) = (said.count(), columns.len());
                let row = facts.row.as_ref().map(ToString::to_string);
                let row = row.or_else(|| table.comment.as_ref().map(ToString::to_string));
                Some(Line {
                    // The line's own copy: the catalog may be read again.
                    name: table.name.clone(),
                    row: row.map(Into::into),
                    described: format!("{said} of {all} columns").into(),
                    standing: overall(&columns),
                })
            })
            .collect();
        cx.notify();
    }

    fn head(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let tables = u64::try_from(self.lines.len()).unwrap_or(u64::MAX);
        let under = self
            .holds
            // A shared string: a cheap reference.
            .clone()
            .unwrap_or_else(|| units::count(tables, "table", "tables").into());
        div()
            .flex_none()
            .px(px(PAGE))
            .py(px(S4))
            .flex()
            .items_center()
            .gap(px(S3))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(div().heading().truncate().child(self.name.to_string()))
                    .child(div().body().text_color(rgb(palette.muted)).child(under)),
            )
            .children(self.describe_button(palette, cx))
            .child(
                Button::new("schema-page-diagram", "Diagram")
                    .icon(Icon::Steps)
                    .render(palette)
                    .debug_selector(|| "schema-page-diagram".to_owned())
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(SchemaEvent::Diagram))),
            )
    }

    /// Describe it, or again, while a model answers; how far it is while
    /// it works.
    fn describe_button(&self, palette: &Palette, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let meaning = self.meaning.as_ref()?.0.read(cx);
        if let Some(progress) = meaning.progress() {
            let words = format!("Describing, {} of {}", progress.done, progress.tables);
            let button = Button::new("schema-progress", words)
                .icon(Icon::Sparkle)
                .render(palette)
                .tabular()
                .on_click(cx.listener(|_, _, _, cx| cx.emit(SchemaEvent::ShowProgress)));
            return Some(button);
        }
        let words = match self.bare().count() {
            0 => "Describe again",
            n if n == self.lines.len() => "Describe it",
            _ => "Describe the rest",
        };
        (meaning.can_describe(cx) && !self.lines.is_empty()).then(|| {
            Button::new("schema-describe", words)
                .icon(Icon::Sparkle)
                .render(palette)
                .debug_selector(|| "schema-describe".to_owned())
                .on_click(cx.listener(|view, _, _, cx| view.describe(cx)))
        })
    }

    /// The tables nothing is said of.
    fn bare(&self) -> impl Iterator<Item = &Line> {
        let nothing = |line: &&Line| line.standing == Standing::Nothing;
        self.lines.iter().filter(nothing)
    }

    /// Describes its tables alone: those nobody described, or all of them
    /// again.
    fn describe(&self, cx: &mut Context<Self>) {
        // The run's own names.
        let rest: Vec<_> = self.bare().map(|line| line.name.clone()).collect();
        let tables = if rest.is_empty() {
            self.lines.iter().map(|line| line.name.clone()).collect()
        } else {
            rest
        };
        if let Some((meaning, _)) = &self.meaning {
            meaning.update(cx, |meaning, cx| meaning.describe_new(tables, cx));
        }
    }

    fn row(&self, at: usize, palette: &Palette, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let line = self.lines.get(at)?;
        let muted = rgb(palette.muted);
        // Shared strings: cheap references.
        let row = match &line.row {
            Some(row) => div().child(row.clone()),
            None => div().text_color(muted).child("Not described"),
        };
        Some(
            cells(
                div().mono().truncate().child(line.name.table.to_string()),
                row.truncate(),
                line.described.clone(),
                Some(line.standing),
                palette,
            )
            .id(("schema-table", at))
            .debug_selector(move || format!("schema-table-{at}"))
            .body()
            .cursor_pointer()
            .hover(|row| row.bg(rgb(palette.hover)))
            .on_click(cx.listener(move |view, _, _, cx| {
                if let Some(line) = view.lines.get(at) {
                    // The event's own copy.
                    cx.emit(SchemaEvent::Open(line.name.clone()));
                }
            })),
        )
    }

    fn rows(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Stateful<Div>> {
        let palette = theme::palette(cx);
        range.filter_map(|at| self.row(at, palette, cx)).collect()
    }
}

/// A line's cells, the list's head among them.
fn cells(
    name: Div,
    row: Div,
    described: impl Into<SharedString>,
    mark: Option<Standing>,
    palette: &Palette,
) -> Div {
    let from = match mark {
        None => div().child("From"),
        Some(Standing::Nothing) => div(),
        Some(mark) => standing(mark, palette),
    };
    let mark = mark.map(|_| icon(Icon::Table, ICON, palette.kinds.table));
    div()
        .w_full()
        .h(px(FLAT_ROW))
        .px(px(PAGE))
        .flex()
        .items_center()
        .gap(px(S3))
        .border_b_1()
        .border_color(rgb(palette.line))
        .child(
            div()
                .w(px(TABLE))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(S2))
                .child(div().w(px(ICON)).flex_none().children(mark))
                .child(name.min_w_0()),
        )
        .child(row.flex_1().min_w_0())
        .child(
            div()
                .w(px(DESCRIBED))
                .flex_none()
                .tabular()
                .text_color(rgb(palette.muted))
                .child(described.into()),
        )
        .child(from.w(px(super::meaning::MARK)).flex_none())
}

#[cfg(test)]
#[cfg(feature = "server-tests")]
impl SchemaView {
    /// Each table's name, what a row of it is, and how much is described.
    pub(super) fn said(&self) -> Vec<(String, Option<String>, String)> {
        let line = |line: &Line| {
            let row = line.row.as_ref().map(ToString::to_string);
            (line.name.table.to_string(), row, line.described.to_string())
        };
        self.lines.iter().map(line).collect()
    }
}

impl Render for SchemaView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let answers = self
            .meaning
            .as_ref()
            .is_some_and(|(meaning, _)| meaning.read(cx).answers(cx));
        div()
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(rgb(palette.page))
            .text_color(rgb(palette.work_text))
            .child(self.head(palette, cx))
            .child(
                cells(
                    div().child("Table"),
                    div().child("A row is"),
                    "Described",
                    None,
                    palette,
                )
                .flex_none()
                .border_t_1()
                .bg(rgb(palette.stripe))
                .small()
                .medium()
                .text_color(rgb(palette.muted)),
            )
            .child(
                uniform_list("schema-tables", self.lines.len(), cx.processor(Self::rows))
                    .flex_1()
                    .min_h_0(),
            )
            // Entity handles are cheap references.
            .children(self.telling.clone().filter(|_| answers))
    }
}

impl Shell {
    /// What `schema` holds: its tab, or a new one.
    pub(super) fn open_schema(
        &mut self,
        schema: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let open = self.tabs.iter().position(|tab| {
            let object = tab.object.as_ref().map(|object| &object.view);
            matches!(object, Some(Shown::Schema(view)) if *view.read(cx).name == *schema)
        });
        if let Some(index) = open {
            self.show_tab(index, window, cx);
            return;
        }
        let view = cx.new(|cx| SchemaView::new(schema, cx));
        let about = schema.to_owned(); // the listener's own
        let events = cx.subscribe_in(
            &view,
            window,
            move |shell, _, event, window, cx| match event {
                SchemaEvent::Open(name) => shell.show_meaning_of(name, window, cx),
                SchemaEvent::ShowProgress => shell.show_page(window, cx),
                SchemaEvent::Diagram => shell.open_diagram(&about, None, window, cx),
            },
        );
        self.new_tab("", window, cx);
        let Some(tab) = self.tabs.last_mut() else {
            return;
        };
        let object = ObjectTab {
            view: Shown::Schema(view),
            _events: events,
        };
        object.focus(window, cx);
        tab.object = Some(object);
        tab.title = Some(schema.to_owned().into());
        self.place_meaning(cx);
        cx.notify();
    }
}
