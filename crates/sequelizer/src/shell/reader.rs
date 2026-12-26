//! One cell's value beside the rows, to be read: as tall as the window
//! gives and as wide as the person pulls it, following the cell picked, so
//! ↑ and ↓ go through a column's values. JSON is a member a line, folds,
//! and gives a member's path; anything is searched. Only the lines in view
//! are drawn, and what is long is laid out away from the window's thread.

pub(super) mod window;

use std::collections::BTreeSet;
use std::future::Future;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, App, ClipboardItem, Context, Div, DragMoveEvent, Empty, Entity, EventEmitter,
    FocusHandle, Focusable, HighlightStyle, IntoElement, KeyBinding, ParentElement, Render,
    ScrollStrategy, SharedString, Stateful, Styled, StyledText, Subscription, Task,
    UniformListScrollHandle, Window, actions, div, prelude::*, px, rgb, rgba, uniform_list,
};
use sequelizer_engine::Dialect;
use sequelizer_engine::document::{Document, Hit, INDENT, Row};
use sequelizer_engine::filter::{Family, Filter, Test};
use sequelizer_engine::json::Step;
use sequelizer_engine::rows::Member;

use super::peek::{Cut, holds_at, holds_there};
use super::whole::{CellAt, Whole};
use crate::assets::Icon;
use crate::db::json_path;
use crate::field::{FieldEvent, TextField};
use crate::grid::ResultGrid;
use crate::local::Local;
use crate::theme::size::{HAIR, ICON_SMALL, RADIUS_SMALL, S1, S2, S4};
use crate::theme::ty::{DATA, LH_CODE, Type as _};
use crate::theme::{self, Palette};
use crate::ui::{Button, icon, icon_button, tip};
use crate::units;

actions!(reader, [Close, Find, RowBefore, RowAfter]);

const CONTEXT: &str = "Reader";
/// Kept in the store: how wide it was last pulled.
const WIDTH: &str = "reader.width";
const WIDE: f32 = 440.;
const LEAST: f32 = 300.;
/// The least the rows beside it are left.
const ROWS_LEAST: f32 = 280.;
/// A character of the code face is this much of its size wide.
const CHARACTER: f32 = DATA * 0.6;
/// The room at the left a fold's mark stands in.
const FOLDS: f32 = 20.;
/// Longer values are laid out away from the window's thread.
const AT_ONCE: usize = 64 * 1024;
/// How long a cell stays picked before the rest of its value is read:
/// going down a column reads the one stopped at.
const SETTLED: Duration = Duration::from_millis(150);

pub fn bind_keys(cx: &mut App) {
    let c = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("escape", Close, c),
        KeyBinding::new("cmd-f", Find, c),
        KeyBinding::new("up", RowBefore, c),
        KeyBinding::new("down", RowAfter, c),
    ]);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReaderEvent {
    Closed,
    /// Run the query again for the rest of the value.
    ReadOn,
    /// The row that many below: pick its cell.
    Row(i64),
    /// Narrow the table's rows by this.
    Filter(Box<Filter>),
    /// Show the member at this path as a column of its own, or take that
    /// off.
    Column(Box<[Step]>),
}

/// The value's cell, as its grid has it.
pub(super) struct Cell {
    pub at: CellAt,
    /// Whose words a path into it is said in.
    pub dialect: Dialect,
    /// The rows it is among, which say what is a column already.
    pub grid: Entity<ResultGrid>,
    /// What its column is called there.
    pub title: Box<str>,
    /// The column it is in, and where: a member shown as a column of its
    /// own is within one of the table's.
    pub column: Box<str>,
    pub within: Box<[Step]>,
    pub type_name: Box<str>,
    /// What is in it can be reached by its path.
    pub reachable: bool,
    /// A member of it can be a column of its own.
    pub addable: bool,
    /// Filters can be made from it: it is a table's cell.
    pub filterable: bool,
    /// What the grid holds of it: all of it, or its start.
    pub held: Option<Box<str>>,
}

impl Cell {
    /// The path of the member on `line`, from the column it is in, and the
    /// filter that holds the rows to its value.
    fn member(&self, document: &Document, line: u32) -> Option<(Box<[Step]>, Option<Test>)> {
        let path = document.path(line).filter(|path| !path.is_empty())?;
        let whole: Box<[Step]> = self.within.iter().chain(&path).cloned().collect();
        let test = holds_there(document, line).map(|test| match test {
            Test::PathEquals { value, .. } => holds_at(&whole, value),
            test => test,
        });
        Some((whole, test))
    }
}

enum Shows {
    /// Being read, or no cell picked yet.
    Nothing,
    Null,
    Value(Arc<Document>),
}

/// The edge is being pulled.
struct Edge;

pub(super) struct ReaderView {
    focus: FocusHandle,
    open: bool,
    width: f32,
    cell: Option<Cell>,
    shows: Shows,
    /// How many bytes the value is.
    size: usize,
    /// Set while only the value's start is here.
    cut: Option<Cut>,
    /// The lines whose members are put away.
    folded: BTreeSet<u32>,
    /// The rows drawn, for the width in characters they were parted at.
    rows: Vec<Row>,
    parted: usize,
    /// The width they were parted at last: 0 in `parted` asks for it again.
    last: usize,
    chosen: Option<u32>,
    find: Entity<TextField>,
    found: Vec<Hit>,
    /// The one of `found` gone to.
    at: usize,
    copied: Option<SharedString>,
    scroll: UniformListScrollHandle,
    reading: Option<Task<()>>,
    /// Its width about to be kept.
    keeping: Option<Task<()>>,
    _typed: Subscription,
}

impl EventEmitter<ReaderEvent> for ReaderView {}

impl Focusable for ReaderView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

/// The room at the left of its lines: for the folds' marks, or in line
/// with the words over it.
const fn margin(document: &Document) -> f32 {
    if document.is_json() { FOLDS } else { S4 - S1 }
}

/// `value` laid out for its type.
fn laid_out(type_name: &str, value: &str) -> Document {
    let json = Family::of(type_name) == Family::Json || value.starts_with(['{', '[']);
    json.then(|| Document::json(value))
        .flatten()
        .unwrap_or_else(|| Document::plain(value))
}

/// The way to a member, as it is said: `device › os`, `tags › 2`.
fn path_words(path: &[Step]) -> String {
    let steps: Vec<String> = path
        .iter()
        .map(|step| match step {
            Step::Key(key) => key.to_string(),
            Step::Index(at) => at.to_string(),
        })
        .collect();
    steps.join(" › ")
}

impl ReaderView {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        let find = cx.new(|cx| {
            TextField::new("", cx)
                .with_icon(Icon::Search)
                .with_placeholder("Find in it")
        });
        let typed = cx.subscribe(&find, |view, _, event: &FieldEvent, cx| match event {
            FieldEvent::Changed => view.look(cx),
            FieldEvent::Submit => view.next(false, cx),
        });
        let kept = cx.global::<Local>().ask(|store| store.setting(WIDTH));
        cx.spawn(async move |view, cx| {
            if let Some(Ok(Some(kept))) = kept.await
                && let Ok(width) = kept.parse::<f32>()
            {
                view.update(cx, |view, cx| {
                    view.width = width.max(LEAST);
                    cx.notify();
                })
                // The window closed meanwhile.
                .ok();
            }
        })
        .detach();
        Self {
            focus: cx.focus_handle(),
            open: false,
            width: WIDE,
            cell: None,
            shows: Shows::Nothing,
            size: 0,
            cut: None,
            folded: BTreeSet::new(),
            rows: Vec::new(),
            parted: 0,
            last: 80,
            chosen: None,
            find,
            found: Vec::new(),
            at: 0,
            copied: None,
            scroll: UniformListScrollHandle::new(),
            reading: None,
            keeping: None,
            _typed: typed,
        }
    }

    pub(super) const fn is_open(&self) -> bool {
        self.open
    }

    /// The cell it shows.
    pub(super) fn at(&self) -> Option<CellAt> {
        self.cell.as_ref().map(|cell| cell.at)
    }

    /// Whether it shows `at`, which the grid still has as `held`.
    pub(super) fn is_of(&self, at: CellAt, held: Option<&str>) -> bool {
        let cell = self.cell.as_ref();
        cell.is_some_and(|cell| cell.at == at && cell.held.as_deref() == held)
    }

    /// How wide it is drawn beside rows that have `panel` between them.
    pub(super) const fn width_in(&self, panel: f32) -> f32 {
        self.width.min(panel - ROWS_LEAST).max(LEAST)
    }

    /// Parts its lines for the room it has, where that changed: as it is
    /// about to be drawn, so what is drawn always fits.
    pub(super) fn fit(&mut self, panel: f32) {
        let Shows::Value(document) = &self.shows else {
            return;
        };
        let room = self.width_in(panel) - margin(document) - S1 - S1 - S2;
        let characters = units::index_of(room / CHARACTER, usize::from(u16::MAX));
        if self.parted != characters {
            self.rows = document.rows(characters, &self.folded);
            self.parted = characters;
            self.last = characters;
        }
    }

    pub(super) fn open(&mut self, cx: &mut Context<Self>) {
        self.open = true;
        cx.notify();
    }

    pub(super) fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        self.cell = None;
        self.shows = Shows::Nothing;
        self.rows = Vec::new();
        self.found = Vec::new();
        self.reading = None;
        cx.emit(ReaderEvent::Closed);
        cx.notify();
    }

    /// No cell is picked, or its row isn't read yet.
    pub(super) fn show_nothing(&mut self, cx: &mut Context<Self>) {
        self.cell = None;
        self.reading = None;
        self.put(Shows::Nothing, 0, cx);
    }

    /// Shows `cell`: what the grid holds of it, or where that is only the
    /// start, all that `rest` reads.
    pub(super) fn show(
        &mut self,
        cell: Cell,
        rest: Option<impl Future<Output = Whole> + 'static>,
        cx: &mut Context<Self>,
    ) {
        let json = Family::of(&cell.type_name) == Family::Json;
        self.cell = Some(cell);
        self.reading = None;
        // The start of a JSON value isn't JSON: it waits for the rest,
        // rather than change its shape under the person's eyes.
        if rest.is_some() && json {
            self.put(Shows::Nothing, 0, cx);
        } else {
            self.show_held(cx);
        }
        if let Some(rest) = rest {
            self.read_on(rest, SETTLED, cx);
        }
    }

    /// The rest of the value, asked for by the person.
    pub(super) fn read_again(
        &mut self,
        whole: impl Future<Output = Whole> + 'static,
        cx: &mut Context<Self>,
    ) {
        self.read_on(whole, Duration::ZERO, cx);
    }

    fn show_held(&mut self, cx: &mut Context<Self>) {
        let Some(cell) = &self.cell else {
            return;
        };
        let Some(held) = &cell.held else {
            return self.put(Shows::Null, 0, cx);
        };
        let (document, size) = (laid_out(&cell.type_name, held), held.len());
        self.put(Shows::Value(Arc::new(document)), size, cx);
    }

    /// Reads the value whole after `wait`, laid out away from the window's
    /// thread where it is long. What is shown meanwhile stays.
    fn read_on(
        &mut self,
        whole: impl Future<Output = Whole> + 'static,
        wait: Duration,
        cx: &mut Context<Self>,
    ) {
        self.cut = Some(Cut::Reading);
        // The task's own copy, to lay the value out.
        let type_name = self.cell.as_ref().map(|cell| cell.type_name.clone());
        let type_name = type_name.unwrap_or_default();
        self.reading = Some(cx.spawn(async move |view, cx| {
            cx.background_executor().timer(wait).await;
            let read = match whole.await {
                Whole::Is(Some(value)) => {
                    let size = value.len();
                    let lay = async move { laid_out(&type_name, &value) };
                    let document = if size > AT_ONCE {
                        cx.background_spawn(lay).await
                    } else {
                        lay.await
                    };
                    Ok((Shows::Value(Arc::new(document)), size))
                }
                Whole::Is(None) => Ok((Shows::Null, 0)),
                Whole::AskAgain => Err(Cut::AskAgain),
                Whole::Gone(why) => Err(Cut::Gone(why)),
            };
            view.update(cx, |view, cx| match read {
                Ok((shows, size)) => view.put(shows, size, cx),
                Err(why) => {
                    if matches!(view.shows, Shows::Nothing) {
                        view.show_held(cx);
                    }
                    view.cut = Some(why);
                    cx.notify();
                }
            })
            // The window closed meanwhile.
            .ok();
        }));
        cx.notify();
    }

    fn put(&mut self, shows: Shows, size: usize, cx: &mut Context<Self>) {
        self.shows = shows;
        self.size = size;
        self.cut = None;
        self.folded.clear();
        self.chosen = None;
        self.copied = None;
        self.parted = 0;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.look(cx);
    }

    fn document(&self) -> Option<&Arc<Document>> {
        match &self.shows {
            Shows::Value(document) => Some(document),
            Shows::Nothing | Shows::Null => None,
        }
    }

    // ---- Finding ----

    pub(super) fn focus_find(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.find.read(cx).focus_handle(cx).focus(window, cx);
    }

    /// Finds what is typed in the value shown, and goes to the first.
    fn look(&mut self, cx: &mut Context<Self>) {
        let words = self.find.read(cx).text();
        self.found = self
            .document()
            .map_or_else(Vec::new, |document| document.find(words));
        self.at = 0;
        self.go_to_found();
        cx.notify();
    }

    fn next(&mut self, back: bool, cx: &mut Context<Self>) {
        let all = self.found.len();
        if all > 0 {
            self.at = (self.at + if back { all - 1 } else { 1 }) % all;
            self.go_to_found();
            cx.notify();
        }
    }

    /// Opens what the one found is folded in, and scrolls to it.
    fn go_to_found(&mut self) {
        let (Some(hit), Shows::Value(document)) = (self.found.get(self.at), &self.shows) else {
            return;
        };
        let opened = document
            .around(hit.line)
            .filter(|line| self.folded.remove(line))
            .count();
        if opened > 0 || self.parted == 0 {
            self.rows = document.rows(self.last, &self.folded);
            self.parted = self.last;
        }
        let after = |row: &Row| (row.line, row.start) <= (hit.line, hit.start);
        let row = self.rows.partition_point(after).saturating_sub(1);
        self.scroll.scroll_to_item(row, ScrollStrategy::Center);
    }

    // ---- What is done with it ----

    fn fold(&mut self, line: u32, cx: &mut Context<Self>) {
        if !self.folded.remove(&line) {
            self.folded.insert(line);
        }
        self.parted = 0;
        cx.notify();
    }

    /// Says why what was asked can't be done, where it was asked.
    pub(super) fn say(&mut self, why: &'static str, cx: &mut Context<Self>) {
        self.copied = Some(why.into());
        cx.notify();
    }

    fn copy(&mut self, text: String, said: &'static str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = Some(said.into());
        cx.notify();
    }

    fn filter(&self, test: Test, cx: &mut Context<Self>) {
        if let Some(cell) = &self.cell {
            cx.emit(ReaderEvent::Filter(Box::new(Filter {
                // The filter's own copies.
                column: cell.column.clone(),
                type_name: cell.type_name.clone(),
                test,
            })));
        }
    }

    /// The edge pulled to `event`'s place.
    fn pull(&mut self, event: &DragMoveEvent<Edge>, cx: &mut Context<Self>) {
        let width = f32::from(event.bounds.right() - event.event.position.x).max(LEAST);
        if (width - self.width).abs() < 1. {
            return;
        }
        self.width = width;
        // Once it is let go of, or held still.
        self.keeping = Some(cx.spawn(async move |_, cx| {
            cx.background_executor().timer(SETTLED).await;
            cx.update(|cx| {
                cx.global::<Local>().send(move |store| {
                    // Not kept, it holds as long as the window.
                    store.set_setting(WIDTH, &format!("{width:.0}")).ok();
                });
            });
        }));
        cx.notify();
    }

    // ---- Drawing ----

    fn head(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let (title, note) = self.cell.as_ref().map_or_else(
            || (SharedString::from("Value"), SharedString::default()),
            |cell| {
                let title = format!("{} · row {}", cell.title, units::grouped(cell.at.row + 1));
                let size = units::bytes(u64::try_from(self.size).unwrap_or(u64::MAX));
                let note = match (&self.shows, &self.cut) {
                    (Shows::Value(_), None) => format!("{} · {size}", cell.type_name),
                    _ => cell.type_name.to_string(),
                };
                (title.into(), note.into())
            },
        );
        let press = |id: &'static str, which, said: &'static str, keys: Option<&'static str>| {
            icon_button(id, which, palette.muted, palette)
                .debug_selector(move || id.to_owned())
                .tooltip(tip(said, keys))
        };
        div()
            .flex_none()
            .pl(px(S4))
            .pr(px(S2))
            .py(px(S2))
            .flex()
            .items_center()
            .gap(px(S2))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().body().semibold().truncate().child(title))
                    .child(
                        div()
                            .caption()
                            .tabular()
                            .truncate()
                            .text_color(rgb(palette.muted))
                            .child(note),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(px(HAIR))
                    .child(
                        press("reader-up", Icon::ArrowUp, "The row before", Some("↑"))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ReaderEvent::Row(-1)))),
                    )
                    .child(
                        press("reader-down", Icon::ArrowDown, "The row after", Some("↓"))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ReaderEvent::Row(1)))),
                    )
                    .child(
                        press("reader-close", Icon::Close, "Close", Some("esc"))
                            .on_click(cx.listener(|view, _, _, cx| view.close(cx))),
                    ),
            )
    }

    fn find_bar(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let typed = !self.find.read(cx).text().is_empty();
        let said = match self.found.len() {
            0 if typed && self.document().is_some() => "None".to_owned(),
            0 => String::new(),
            all => format!(
                "{} of {}",
                self.at + 1,
                units::grouped(u64::try_from(all).unwrap_or(0))
            ),
        };
        let step = |id: &'static str, which, said: &'static str, back: bool| {
            icon_button(id, which, palette.muted, palette)
                .debug_selector(move || id.to_owned())
                .tooltip(tip(said, None))
                .on_click(cx.listener(move |view, _, _, cx| view.next(back, cx)))
        };
        div()
            .flex_none()
            .px(px(S4))
            .pb(px(S2))
            .flex()
            .items_center()
            .gap(px(S1))
            // An entity handle is a cheap reference.
            .child(div().flex_1().min_w_0().child(self.find.clone()))
            .when(typed, |bar| {
                bar.child(
                    div()
                        .px(px(S1))
                        .flex_none()
                        .caption()
                        .tabular()
                        .text_color(rgb(palette.muted))
                        .child(said),
                )
            })
            .when(!self.found.is_empty(), |bar| {
                bar.child(step(
                    "reader-find-before",
                    Icon::ChevronLeft,
                    "The one before",
                    true,
                ))
                .child(step(
                    "reader-find-after",
                    Icon::ChevronRight,
                    "The one after (↵)",
                    false,
                ))
            })
    }

    /// The rows in view.
    fn lines(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Stateful<Div>> {
        let palette = theme::palette(cx);
        let Some(document) = self.document() else {
            return Vec::new();
        };
        let rows = self.rows.get(range).unwrap_or_default();
        rows.iter()
            .map(|row| self.line(document, row, palette, cx))
            .collect()
    }

    fn line(
        &self,
        document: &Document,
        row: &Row,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let at = row.line;
        let goes_on = row.start > 0;
        let hang = if goes_on && document.is_json() {
            INDENT
        } else {
            0
        };
        let set_in = document.depth(at) * INDENT + hang;
        // Never more than half the width: see `Document::rows`.
        let set_in = u16::try_from(set_in.min(self.parted / 2)).unwrap_or(0);
        let folds = document.closes(at).filter(|_| !goes_on);
        let is_folded = self.folded.contains(&at);
        let choosable = document.is_json() && !document.is_closing(at);
        let text = StyledText::new(document.row(row).to_owned())
            .with_highlights(self.inks(document, row, palette));
        div()
            .id(("reader-line", (u64::from(at) << 32) | u64::from(row.start)))
            .debug_selector(move || format!("reader-line-{at}"))
            .h(px(LH_CODE))
            .w_full()
            .flex()
            .items_center()
            .pl(px(f32::from(set_in) * CHARACTER))
            .mono()
            .whitespace_nowrap()
            .when(self.chosen == Some(at), |d| d.bg(rgb(palette.selection)))
            .when(choosable, |d| {
                d.cursor_pointer()
                    .when(self.chosen != Some(at), |d| {
                        d.hover(|s| s.bg(rgb(palette.hover)))
                    })
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.chosen = Some(at);
                        view.copied = None;
                        cx.notify();
                    }))
            })
            .child(
                div()
                    .w(px(margin(document)))
                    .h_full()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(folds.is_some(), |mark| {
                        let which = if is_folded {
                            Icon::ChevronRight
                        } else {
                            Icon::ChevronDown
                        };
                        mark.child(
                            div()
                                .id(("reader-fold", at))
                                .debug_selector(move || format!("reader-fold-{at}"))
                                .p(px(HAIR))
                                .rounded(px(RADIUS_SMALL))
                                .hover(|s| s.bg(rgb(palette.line)))
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    cx.stop_propagation();
                                    view.fold(at, cx);
                                }))
                                .child(icon(which, ICON_SMALL, palette.muted)),
                        )
                    }),
            )
            .child(text)
            .when_some(folds.filter(|_| is_folded), |d, last| {
                d.child(
                    div()
                        .text_color(rgb(palette.muted))
                        .child(format!(" {} … ", document.members(at))),
                )
                .child(document.line(last).to_owned())
            })
    }

    /// How a row's text is inked: keys, texts and numbers as SQL's are,
    /// and what was found on a ground of its own.
    fn inks(
        &self,
        document: &Document,
        row: &Row,
        palette: &Palette,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let (from, to) = (row.start, row.end);
        let key = u32::try_from(document.key(row.line)).unwrap_or(u32::MAX);
        let value_at = if key == 0 { 0 } else { key.saturating_add(2) };
        let line = document.line(row.line);
        let value = usize::try_from(value_at).ok().and_then(|at| line.get(at..));
        let ink = match value.and_then(|value| value.bytes().next()) {
            _ if !document.is_json() => palette.code.text,
            Some(b'"') => palette.code.string,
            Some(b'-' | b'0'..=b'9' | b't' | b'f' | b'n') => palette.code.number,
            _ => palette.code.operator,
        };
        let first = self
            .found
            .partition_point(|hit| (hit.line, hit.end) <= (row.line, from));
        let hits: Vec<(usize, &Hit)> = self
            .found
            .iter()
            .enumerate()
            .skip(first)
            .take_while(|(_, hit)| hit.line == row.line && hit.start < to)
            .collect();
        // Where the ink or the ground changes, in order.
        let mut edges = vec![from, to];
        let inner = [key, value_at].into_iter();
        let inner = inner.chain(hits.iter().flat_map(|(_, hit)| [hit.start, hit.end]));
        edges.extend(inner.filter(|at| (from..to).contains(at)));
        edges.sort_unstable();
        edges.dedup();
        edges
            .iter()
            .zip(edges.iter().skip(1))
            .map(|(&start, &end)| {
                let hit = hits.iter().find(|(_, h)| h.start <= start && start < h.end);
                let ink = match hit {
                    Some((at, _)) if *at == self.at => palette.on_accent,
                    _ if start < key => palette.code.keyword,
                    _ if start < value_at => palette.code.operator,
                    _ => ink,
                };
                let ground = hit.map(|(at, _)| {
                    if *at == self.at {
                        rgb(palette.accent)
                    } else {
                        rgba(palette.code.selection)
                    }
                });
                let bytes = usize::try_from(start - from).unwrap_or(0)
                    ..usize::try_from(end - from).unwrap_or(0);
                let style = HighlightStyle {
                    color: Some(rgb(ink).into()),
                    background_color: ground.map(Into::into),
                    ..HighlightStyle::default()
                };
                (bytes, style)
            })
            .collect()
    }

    /// Shows the member chosen as a column of its own, or takes that off a
    /// table; a query's own list says what it shows.
    fn column_button(
        cell: &Cell,
        path: Box<[Step]>,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        let grid = cell.grid.read(cx);
        let name = Member::of(&cell.column, &path).name;
        let shown = grid
            .columns()
            .is_some_and(|columns| columns.iter().any(|column| column.name == name));
        if !cell.addable || (shown && !grid.is_table()) {
            return None;
        }
        let label = if shown {
            "Take it off"
        } else {
            "Add as column"
        };
        Some(
            Button::new("reader-column", label)
                .small()
                .disabled(grid.is_going_back())
                .render(palette)
                .debug_selector(|| "reader-column".to_owned())
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.copied = None;
                    // The event's own copy.
                    cx.emit(ReaderEvent::Column(path.clone()));
                })),
        )
    }

    /// Under the value: that only its start is here, or what can be done
    /// with it, or with the member chosen.
    fn foot(&self, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let cell = self.cell.as_ref()?;
        let bar = div()
            .flex_none()
            .px(px(S4))
            .py(px(S2))
            .border_t_1()
            .border_color(rgb(palette.line))
            .flex()
            .flex_col()
            .gap(px(S2));
        let quiet = |words: SharedString| {
            div()
                .flex_1()
                .min_w_0()
                .caption()
                .text_color(rgb(palette.muted))
                .child(words)
        };
        let document = self.document();
        let chosen = self
            .chosen
            .zip(document)
            .and_then(|(line, document)| cell.member(document, line));
        let copy = |id: &'static str, label: &'static str| {
            Button::new(id, label)
                .small()
                .icon(Icon::Copy)
                .render(palette)
                .debug_selector(move || id.to_owned())
        };
        let said = self.copied.clone();
        let line = div().flex().items_center().gap(px(S2));
        let cut = self.cut.as_ref().map(|cut| {
            let again = *cut == Cut::AskAgain;
            div()
                .debug_selector(|| "reader-cut".to_owned())
                .flex()
                .items_center()
                .gap(px(S2))
                .child(quiet(cut.words()))
                .when(again, |d| {
                    d.child(
                        Button::new("reader-read-on", "Read it whole")
                            .small()
                            .render(palette)
                            .debug_selector(|| "reader-read-on".to_owned())
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ReaderEvent::ReadOn))),
                    )
                })
        });
        let acts = if let Some((path, test)) = chosen {
            let sql = json_path(cell.dialect, &cell.column, &path);
            Some(
                line.child(quiet(said.unwrap_or_else(|| path_words(&path).into())).truncate())
                    .when(cell.reachable, |line| {
                        line.child(copy("reader-copy-path", "Copy path").on_click(cx.listener(
                            move |view, _, _, cx| {
                                // The clipboard's own copy.
                                view.copy(sql.clone(), "Copied its path, as SQL", cx);
                            },
                        )))
                    })
                    .children(Self::column_button(cell, path, palette, cx))
                    .children(test.filter(|_| cell.filterable).map(|test| {
                        Button::new("reader-filter", "Filter by it")
                            .small()
                            .render(palette)
                            .debug_selector(|| "reader-filter".to_owned())
                            .on_click(cx.listener(move |view, _, _, cx| {
                                // The filter's own copy.
                                view.filter(test.clone(), cx);
                            }))
                    })),
            )
        } else {
            document.map(|document| {
                let tell = if document.is_json() {
                    "Press a line for its path"
                } else {
                    ""
                };
                let label = if self.cut.is_some() {
                    "Copy its start"
                } else {
                    "Copy value"
                };
                line.child(quiet(said.unwrap_or_else(|| tell.into())))
                    .child(
                        copy("reader-copy", label).on_click(cx.listener(|view, _, _, cx| {
                            if let Some(document) = view.document() {
                                let text = document.written();
                                view.copy(text, "Copied", cx);
                            }
                        })),
                    )
            })
        };
        (cut.is_some() || acts.is_some()).then(|| bar.children(cut).children(acts))
    }

    fn body(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let quiet = |words: &'static str| {
            div()
                .flex_1()
                .px(px(S4))
                .py(px(S2))
                .text_color(rgb(palette.muted))
                .child(words)
        };
        match &self.shows {
            Shows::Nothing if self.cell.is_some() => {
                let words = quiet("Reading…");
                crate::motion::soon("reader-reading", words).into_any_element()
            }
            Shows::Nothing => quiet("Pick a cell to read it here.").into_any_element(),
            Shows::Null => quiet("NULL").mono().italic().into_any_element(),
            Shows::Value(_) => div()
                .flex_1()
                .min_h_0()
                .px(px(S1))
                .child(
                    uniform_list("reader-lines", self.rows.len(), cx.processor(Self::lines))
                        .track_scroll(&self.scroll)
                        .size_full(),
                )
                .into_any_element(),
        }
    }
}

impl Render for ReaderView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        div()
            .id("reader")
            .debug_selector(|| "reader".to_owned())
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|view, _: &Close, _, cx| view.close(cx)))
            .on_action(cx.listener(|view, _: &Find, window, cx| view.focus_find(window, cx)))
            .on_action(cx.listener(|_, _: &RowBefore, _, cx| cx.emit(ReaderEvent::Row(-1))))
            .on_action(cx.listener(|_, _: &RowAfter, _, cx| cx.emit(ReaderEvent::Row(1))))
            .on_drag_move(cx.listener(|view, event: &DragMoveEvent<Edge>, _, cx| {
                view.pull(event, cx);
            }))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .border_l_1()
            .border_color(rgb(palette.line))
            .bg(rgb(palette.work))
            .text_color(rgb(palette.work_text))
            .child(self.head(palette, cx))
            .child(self.find_bar(palette, cx))
            .child(self.body(palette, cx))
            .children(self.foot(palette, cx))
            .child(
                div()
                    .id("reader-edge")
                    .debug_selector(|| "reader-edge".to_owned())
                    .absolute()
                    .left(px(-S1))
                    .top_0()
                    .bottom_0()
                    .w(px(S2))
                    .cursor_col_resize()
                    .on_drag(Edge, |_, _, _, cx| cx.new(|_| Empty)),
            )
    }
}
