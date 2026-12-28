//! A peek at one cell, opened by Space or a click on a link, under the
//! cell: a JSON value laid out a member a line (click one for its path),
//! the row a foreign key points to, or any other value whole. In a
//! table's tab the value is read again by the row's key when the page cut
//! it; a result's cells are shown as the grid holds them.

use std::future::Future;
use std::sync::Arc;

use gpui::{
    AnyElement, App, ClipboardItem, Context, EventEmitter, FocusHandle, Focusable, IntoElement,
    KeyBinding, ParentElement, Pixels, Point, Render, SharedString, Styled, Task, Window, actions,
    anchored, deferred, div, prelude::*, px, rgb,
};
use sequelizer_engine::document::Document;
use sequelizer_engine::filter::{Family, Filter, Test};
use sequelizer_engine::json::{Scalar, Step};
use sequelizer_engine::{Dialect, Reference};

use super::whole::Whole;
use crate::assets::Icon;
use crate::db::{Fields, json_path};
use crate::grid::ResultGrid;
use crate::theme::size::{RADIUS, RADIUS_LARGE, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, icon_button, popover_shadow, tip};
use crate::units;

actions!(peek, [Close, Beside]);

const CONTEXT: &str = "Peek";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Close, Some(CONTEXT)),
        KeyBinding::new("space", Close, Some(CONTEXT)),
        KeyBinding::new("enter", Beside, Some(CONTEXT)),
    ]);
}

/// Lines of a JSON value shown before the rest is left out.
const JSON_LINES: usize = 400;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeekEvent {
    Closed,
    /// Run the query again for the rest of the value.
    ReadOn,
    /// Show the member at this path as a column of its own.
    Column(Box<[Step]>),
    /// Show the value beside the rows, where there is room to read it.
    Beside,
    /// Narrow the table's rows by these.
    Filter(Vec<Filter>),
    /// Open a table, narrowed by these.
    Open {
        schema: Box<str>,
        name: Box<str>,
        filters: Vec<Filter>,
    },
}

/// What a foreign key points to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pointed {
    pub schema: Box<str>,
    pub name: Box<str>,
    pub constraint: Box<str>,
    /// The other end's columns and the values they must hold.
    pub columns: Vec<(Box<str>, Box<str>)>,
    pub values: Vec<Box<str>>,
    /// This table's filters that find every row pointing there.
    pub here: Vec<Filter>,
}

/// The filters that find the row a key points to, in its own table.
fn opened_filters(pointed: &Pointed) -> Vec<Filter> {
    pointed
        .columns
        .iter()
        .zip(&pointed.values)
        .map(|((column, type_name), value)| Filter {
            // The filter's own copies.
            column: column.clone(),
            type_name: type_name.clone(),
            test: Test::Equals(value.clone()),
        })
        .collect()
}

/// The test that a JSON column holds what this line of a value does, where
/// it does; `None` for a line that holds others, or null.
pub(super) fn holds_there(document: &Document, line: u32) -> Option<Test> {
    let path = document.path(line)?;
    let scalar = document.scalar(line)?;
    Some(holds_at(&path, Scalar::text(&scalar)?.into()))
}

/// The test that a JSON column holds `value` at `path`.
pub(super) fn holds_at(path: &[Step], value: Box<str>) -> Test {
    Test::PathEquals {
        path: path
            .iter()
            .map(|step| match step {
                Step::Key(key) => key.clone(),
                Step::Index(i) => i.to_string().into(),
            })
            .collect(),
        value,
    }
}

/// How to show a cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Plan {
    /// As the grid holds it.
    Show(Body),
    /// The start of it, which is all the page holds, while the rest is
    /// read.
    Cut(Body),
    /// Read the row a foreign key points to.
    Follow(Box<Pointed>),
}

/// How to show the cell at `row`, `column` of `grid`, given the table's
/// foreign keys (none for a statement's result). `None` when the row
/// isn't held.
pub(super) fn plan(
    grid: &ResultGrid,
    references: &[Reference],
    row: u64,
    column: usize,
) -> Option<Plan> {
    let columns = grid.columns()?;
    let this = columns.get(column)?;
    let (value, cut) = grid.cell(row, column)?;
    if let Some(reference) = references.iter().find(|r| r.columns.contains(&this.name))
        && value.is_some()
    {
        // Every column of the key, from the same row: all must be held
        // and none NULL, or the key points nowhere.
        let held: Option<Vec<(&str, &str, &str)>> = reference
            .columns
            .iter()
            .map(|name| {
                let at = columns.iter().position(|c| c.name == *name)?;
                let (value, _) = grid.cell(row, at)?;
                Some((&**name, &*columns.get(at)?.type_name, value?))
            })
            .collect();
        if let Some(held) = held {
            // The peek's own copies: the grid may page past the row.
            return Some(Plan::Follow(Box::new(Pointed {
                schema: reference.other_schema.clone(),
                name: reference.other_name.clone(),
                constraint: reference.constraint.clone(),
                columns: reference
                    .other_columns
                    .iter()
                    .zip(&held)
                    .map(|(other, (_, type_name, _))| (other.clone(), Box::from(*type_name)))
                    .collect(),
                values: held.iter().map(|(_, _, v)| Box::from(*v)).collect(),
                here: held
                    .iter()
                    .map(|(name, type_name, value)| Filter {
                        column: Box::from(*name),
                        type_name: Box::from(*type_name),
                        test: Test::Equals(Box::from(*value)),
                    })
                    .collect(),
            })));
        }
    }
    let body = PeekView::value_body(&this.type_name, value);
    Some(if cut {
        Plan::Cut(body)
    } else {
        Plan::Show(body)
    })
}

/// Why only the start of a value is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Cut {
    /// The rest is being read.
    Reading,
    /// The query would have to run again, which the person says.
    AskAgain,
    /// The rest can't be had, and why.
    Gone(SharedString),
}

impl Cut {
    pub(super) fn words(&self) -> SharedString {
        match self {
            Self::Reading => "Only its start so far. Reading the rest…".into(),
            Self::AskAgain => "Only its start is here. The rest needs the query run again.".into(),
            Self::Gone(why) => format!("Only its start is here. {why}").into(),
        }
    }
}

/// What the peek shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    Reading,
    Null,
    Text(SharedString),
    Json(Arc<Document>),
    /// The row a key points to, or `None` when no row has those values.
    Row {
        pointed: Box<Pointed>,
        row: Option<Fields>,
    },
    /// Why there is nothing to show.
    Gone(SharedString),
}

pub(super) struct PeekView {
    focus: FocusHandle,
    open: bool,
    anchor: Point<Pixels>,
    /// "meta · row 48117703".
    title: SharedString,
    /// "jsonb · 212 B".
    note: SharedString,
    dialect: Dialect,
    column: Box<str>,
    type_name: Box<str>,
    /// Filters can be made from it: it is a table's cell.
    filterable: bool,
    /// A member of it can be a column of its own.
    addable: bool,
    body: Body,
    /// Set while `body` is only the value's start.
    cut: Option<Cut>,
    /// The JSON line chosen, for its path.
    chosen: Option<u32>,
    copied: Option<SharedString>,
    reading: Option<Task<()>>,
}

impl EventEmitter<PeekEvent> for PeekView {}

impl Focusable for PeekView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// What a cell is, for its peek.
pub(super) struct Cell<'a> {
    /// Whose words a path into it is said in.
    pub dialect: Dialect,
    pub column: &'a str,
    pub type_name: &'a str,
    /// The grid's row number, from 1.
    pub row: u64,
    pub anchor: Point<Pixels>,
    pub filterable: bool,
    /// A member of it can be a column of its own.
    pub addable: bool,
}

impl PeekView {
    pub(super) fn new(cx: &Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            open: false,
            anchor: Point::default(),
            title: SharedString::default(),
            note: SharedString::default(),
            dialect: Dialect::Postgres,
            column: Box::from(""),
            type_name: Box::from(""),
            filterable: false,
            addable: false,
            body: Body::Reading,
            cut: None,
            chosen: None,
            copied: None,
            reading: None,
        }
    }

    /// Opens on `cell`, showing `body` (or reading it, with `reading`).
    pub(super) fn show(
        &mut self,
        cell: &Cell<'_>,
        body: Body,
        reading: Option<Task<()>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open = true;
        self.anchor = cell.anchor;
        self.title = format!("{} · row {}", cell.column, units::grouped(cell.row)).into();
        self.dialect = cell.dialect;
        self.note = cell.type_name.to_owned().into();
        // The peek's own copies: the grid may page past the cell.
        self.column = cell.column.into();
        self.type_name = cell.type_name.into();
        self.filterable = cell.filterable;
        self.addable = cell.addable;
        self.chosen = None;
        self.copied = None;
        self.reading = reading;
        self.set_body(body, cx);
        self.focus.focus(window, cx);
    }

    /// The value, laid out for its type: JSON a member a line.
    pub(super) fn value_body(type_name: &str, value: Option<&str>) -> Body {
        let Some(value) = value else {
            return Body::Null;
        };
        if Family::of(type_name) == Family::Json
            && let Some(document) = Document::json(value)
        {
            return Body::Json(Arc::new(document));
        }
        Body::Text(value.to_owned().into())
    }

    pub(super) fn set_body(&mut self, body: Body, cx: &mut Context<Self>) {
        let size = match &body {
            Body::Text(text) => Some(text.len()),
            Body::Json(document) => Some(document.size()),
            _ => None,
        };
        if let Some(size) = size {
            let ty = self.type_name.clone();
            self.note = format!("{ty} · {}", units::bytes(u64::try_from(size).unwrap_or(0))).into();
        }
        self.body = body;
        self.cut = None;
        self.dev_press(cx);
        cx.notify();
    }

    /// Shows the value whole once `whole` has read it; its start stays
    /// meanwhile, said to be that.
    pub(super) fn read_on(
        &mut self,
        whole: impl Future<Output = Whole> + 'static,
        cx: &mut Context<Self>,
    ) {
        self.cut = Some(Cut::Reading);
        self.reading = Some(cx.spawn(async move |peek, cx| {
            let whole = whole.await;
            peek.update(cx, |peek, cx| match whole {
                Whole::Is(value) => {
                    let body = Self::value_body(&peek.type_name, value.as_deref());
                    peek.set_body(body, cx);
                }
                Whole::AskAgain => peek.stay_cut(Cut::AskAgain, cx),
                Whole::Gone(why) => peek.stay_cut(Cut::Gone(why), cx),
            })
            // The window closed meanwhile.
            .ok();
        }));
        cx.notify();
    }

    fn stay_cut(&mut self, why: Cut, cx: &mut Context<Self>) {
        self.cut = Some(why);
        cx.notify();
    }

    /// `SEQUELIZER_DEV_PEEK_PRESS=open|here|filter` presses that button once
    /// the body is shown, for screenshots of where it leads. For
    /// development, never in normal use.
    fn dev_press(&mut self, cx: &mut Context<Self>) {
        let Ok(press) = crate::switches::var("SEQUELIZER_DEV_PEEK_PRESS") else {
            return;
        };
        match (press.as_str(), &self.body) {
            (
                "open",
                Body::Row {
                    pointed,
                    row: Some(_),
                },
            ) => {
                let event = PeekEvent::Open {
                    // The event's own copies.
                    schema: pointed.schema.clone(),
                    name: pointed.name.clone(),
                    filters: opened_filters(pointed),
                };
                cx.emit(event);
                self.close(cx);
            }
            ("here", Body::Row { pointed, .. }) => {
                // The event's own copy.
                cx.emit(PeekEvent::Filter(pointed.here.clone()));
                self.close(cx);
            }
            ("filter", Body::Text(_) | Body::Null) => self.filter_by_value(cx),
            _ => {}
        }
    }

    pub(super) fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        self.reading = None;
        cx.emit(PeekEvent::Closed);
        cx.notify();
    }

    fn copy(&mut self, text: String, what: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = Some(format!("Copied {what}").into());
        cx.notify();
    }

    /// The document shown, and the line of it chosen.
    fn chosen_line(&self) -> Option<(&Document, u32)> {
        let Body::Json(document) = &self.body else {
            return None;
        };
        Some((document, self.chosen?))
    }

    fn filter_by_value(&mut self, cx: &mut Context<Self>) {
        let filter = match (&self.body, self.chosen_line()) {
            (Body::Json(_), Some((document, line))) => {
                let Some(test) = holds_there(document, line) else {
                    return;
                };
                test
            }
            (Body::Text(text), _) => Test::Equals(text.to_string().into()),
            (Body::Null, _) => Test::IsNull,
            _ => return,
        };
        cx.emit(PeekEvent::Filter(vec![Filter {
            // The filter's own copies.
            column: self.column.clone(),
            type_name: self.type_name.clone(),
            test: filter,
        }]));
        self.close(cx);
    }

    // ---- Drawing ----

    fn json(&self, document: &Document, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let more = document.len().saturating_sub(JSON_LINES);
        let shown = u32::try_from(document.len().min(JSON_LINES)).unwrap_or(u32::MAX);
        div()
            .id("peek-json")
            .max_h(px(320.))
            .overflow_y_scroll()
            .py(px(S1))
            .children((0..shown).map(|i| {
                let on = self.chosen == Some(i);
                let choosable = !document.is_closing(i);
                let indent = f32::from(u16::try_from(document.depth(i)).unwrap_or(u16::MAX));
                div()
                    .id(("peek-line", i))
                    .debug_selector(move || format!("peek-line-{i}"))
                    .pl(px(S3 + 14. * indent))
                    .pr(px(S3))
                    .rounded(px(RADIUS))
                    .mono()
                    .whitespace_nowrap()
                    .when(on, |d| d.bg(rgb(palette.selection)))
                    .when(choosable, |d| {
                        d.cursor_pointer()
                            .hover(|s| s.bg(rgb(palette.hover)))
                            .on_click(cx.listener(move |peek, _, _, cx| {
                                peek.chosen = Some(i);
                                peek.copied = None;
                                cx.notify();
                            }))
                    })
                    .child(document.line(i).to_owned())
            }))
            .when(more > 0, |d| {
                d.child(
                    div()
                        .px(px(S3))
                        .caption()
                        .text_color(rgb(palette.muted))
                        .child(format!(
                            "and {} more lines",
                            units::grouped(u64::try_from(more).unwrap_or(0))
                        )),
                )
            })
            .into_any_element()
    }

    fn row(
        &self,
        pointed: &Pointed,
        row: Option<&Fields>,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let columns: Vec<String> = pointed.columns.iter().map(|(c, _)| c.to_string()).collect();
        let via = format!(
            "{}.{} via {}",
            pointed.name,
            columns.join(", "),
            pointed.constraint
        );
        let fields: Vec<AnyElement> = row
            .into_iter()
            .flatten()
            .filter(|(name, _)| !pointed.columns.iter().any(|(c, _)| c == name))
            .take(6)
            .map(|(name, value)| {
                div()
                    .flex()
                    .gap(px(S3))
                    .child(
                        div()
                            .w(px(120.))
                            .flex_none()
                            .body()
                            .text_color(rgb(palette.muted))
                            .truncate()
                            .child(name.to_string()),
                    )
                    .child(match value {
                        Some(value) => div().mono().truncate().child(value.to_string()),
                        None => div()
                            .mono()
                            .italic()
                            .text_color(rgb(palette.muted))
                            .child("NULL"),
                    })
                    .into_any_element()
            })
            .collect();
        let missing = row.is_none();
        let open = PeekEvent::Open {
            // The tab's own copies.
            schema: pointed.schema.clone(),
            name: pointed.name.clone(),
            filters: opened_filters(pointed),
        };
        // The button's own copy, given on each click.
        let here = pointed.here.clone();
        let here_columns: Vec<&str> = pointed.here.iter().map(|f| &*f.column).collect();
        let all = format!("All rows with this {}", here_columns.join(", "));
        div()
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(div().caption().text_color(rgb(palette.muted)).child(via))
            .when(missing, |d| {
                d.child(div().body().text_color(rgb(palette.warning)).child(
                    "No row there has this value: it was deleted, or the key isn't enforced.",
                ))
            })
            .children(fields)
            .child(
                div()
                    .flex()
                    .gap(px(S2))
                    .child(
                        Button::new("peek-open", format!("Open in {}", pointed.name))
                            .small()
                            .disabled(missing)
                            .render(palette)
                            .debug_selector(|| "peek-open".to_owned())
                            .on_click(cx.listener(move |peek, _, _, cx| {
                                cx.emit(open.clone());
                                peek.close(cx);
                            })),
                    )
                    .when(self.filterable, |d| {
                        d.child(
                            Button::new("peek-here", all)
                                .small()
                                .render(palette)
                                .debug_selector(|| "peek-here".to_owned())
                                .on_click(cx.listener(move |peek, _, _, cx| {
                                    cx.emit(PeekEvent::Filter(here.clone()));
                                    peek.close(cx);
                                })),
                        )
                    }),
            )
            .into_any_element()
    }

    /// Said under a value of which only the start is here.
    fn cut_line(&self, palette: &Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let cut = self.cut.as_ref()?;
        let words = cut.words();
        let ink = match cut {
            Cut::Reading | Cut::AskAgain => palette.muted,
            Cut::Gone(_) => palette.warning,
        };
        Some(
            div()
                .debug_selector(|| "peek-cut".to_owned())
                .flex()
                .items_center()
                .gap(px(S2))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .caption()
                        .text_color(rgb(ink))
                        .child(words),
                )
                .when(*cut == Cut::AskAgain, |d| {
                    d.child(
                        Button::new("peek-read-on", "Read it whole")
                            .small()
                            .render(palette)
                            .debug_selector(|| "peek-read-on".to_owned())
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(PeekEvent::ReadOn))),
                    )
                })
                .into_any_element(),
        )
    }

    fn actions(&self, palette: &Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let path = self.chosen_line().and_then(|(d, line)| d.path(line));
        let (copy_label, copy_text): (String, Option<String>) = match (&self.body, &path) {
            (Body::Json(_), Some(path)) => {
                let sql = json_path(self.dialect, &self.column, path);
                (format!("Copy path {sql}"), Some(sql))
            }
            (Body::Json(document), None) => ("Copy value".to_owned(), Some(document.written())),
            (Body::Text(text), _) => {
                let label = if self.cut.is_some() {
                    "Copy its start"
                } else {
                    "Copy value"
                };
                (label.to_owned(), Some(text.to_string()))
            }
            _ => return None,
        };
        let can_filter = self.filterable
            && self.cut.is_none()
            && match &self.body {
                Body::Json(_) => self
                    .chosen_line()
                    .is_some_and(|(document, line)| holds_there(document, line).is_some()),
                Body::Text(text) => text.len() < 1024 && !text.contains('\n'),
                Body::Null => true,
                _ => false,
            };
        let what = if path.is_some() {
            "the path"
        } else {
            "the value"
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(S2))
                .children(copy_text.map(|text| {
                    Button::new("peek-copy", copy_label)
                        .small()
                        .render(palette)
                        .debug_selector(|| "peek-copy".to_owned())
                        .on_click(cx.listener(move |peek, _, _, cx| {
                            peek.copy(text.clone(), what, cx);
                        }))
                }))
                .when(can_filter, |d| {
                    d.child(
                        Button::new("peek-filter", "Filter by this value")
                            .small()
                            .render(palette)
                            .debug_selector(|| "peek-filter".to_owned())
                            .on_click(cx.listener(|peek, _, _, cx| peek.filter_by_value(cx))),
                    )
                })
                .children(
                    path.filter(|path| self.addable && !path.is_empty())
                        .map(|path| {
                            Button::new("peek-column", "Add as column")
                                .small()
                                .render(palette)
                                .debug_selector(|| "peek-column".to_owned())
                                .on_click(cx.listener(move |peek, _, _, cx| {
                                    // The event's own copy.
                                    cx.emit(PeekEvent::Column(path.clone()));
                                    peek.close(cx);
                                }))
                        }),
                )
                .children(
                    self.copied
                        .clone()
                        .map(|note| div().caption().text_color(rgb(palette.muted)).child(note)),
                )
                .into_any_element(),
        )
    }
}

impl Render for PeekView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            return div().into_any_element();
        }
        let palette = theme::palette(cx);
        let body: AnyElement = match &self.body {
            Body::Reading => div()
                .body()
                .text_color(rgb(palette.muted))
                .child("Reading…")
                .into_any_element(),
            Body::Null => div()
                .mono()
                .italic()
                .text_color(rgb(palette.muted))
                .child("NULL")
                .into_any_element(),
            Body::Text(text) => div()
                .id("peek-text")
                .max_h(px(320.))
                .overflow_y_scroll()
                .mono()
                .child(text.clone())
                .into_any_element(),
            Body::Json(document) => self.json(document, palette, cx),
            Body::Row { pointed, row } => self.row(pointed, row.as_ref(), palette, cx),
            Body::Gone(why) => div()
                .body()
                .text_color(rgb(palette.muted))
                .child(why.clone())
                .into_any_element(),
        };
        let beside = matches!(self.body, Body::Text(_) | Body::Json(_)).then(|| {
            icon_button("peek-beside", Icon::Sidebar, palette.muted, palette)
                .debug_selector(|| "peek-beside".to_owned())
                .tooltip(tip("Read it beside the rows", Some("↵")))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(PeekEvent::Beside)))
        });
        let actions = self.actions(palette, cx);
        let cut = self.cut_line(palette, cx);
        deferred(
            anchored().position(self.anchor).snap_to_window().child(
                div()
                    .id("peek")
                    .debug_selector(|| "peek".to_owned())
                    .key_context(CONTEXT)
                    .track_focus(&self.focus)
                    .on_action(cx.listener(|peek, _: &Close, _, cx| peek.close(cx)))
                    .on_action(cx.listener(|_, _: &Beside, _, cx| cx.emit(PeekEvent::Beside)))
                    .on_mouse_down_out(cx.listener(|peek, _, _, cx| peek.close(cx)))
                    .occlude()
                    .mt(px(S1))
                    .w(px(460.))
                    .p(px(S4))
                    .flex()
                    .flex_col()
                    .gap(px(S3))
                    .rounded(px(RADIUS_LARGE))
                    .border_1()
                    .border_color(rgb(palette.border))
                    .bg(rgb(palette.work))
                    .shadow(popover_shadow(palette))
                    .text_color(rgb(palette.work_text))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(div().body().semibold().mono().child(self.title.clone()))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(S2))
                                    .child(
                                        div()
                                            .caption()
                                            .text_color(rgb(palette.muted))
                                            .child(self.note.clone()),
                                    )
                                    .children(beside),
                            ),
                    )
                    .child(body)
                    .children(cut)
                    .children(actions),
            ),
        )
        .with_priority(2)
        .into_any_element()
    }
}

#[cfg(test)]
#[path = "peek_tests.rs"]
mod tests;
