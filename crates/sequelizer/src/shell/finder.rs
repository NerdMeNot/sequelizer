//! ⌘P, "go to anything": one box that searches every schema's objects,
//! every table's columns and every view's definition, and opens what is
//! picked. With nothing typed it lists the pinned and the recently opened.
//!
//! Objects and columns are the explorer's: its listing and the editor's
//! catalog, both read once per connection, matched here as you type with
//! no round trip. Only view definitions are asked of the server, once
//! typing pauses, at most twenty.

use std::ops::Range;
use std::time::Duration;

use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, HighlightStyle,
    IntoElement, KeyBinding, ParentElement, Render, ScrollHandle, SharedString, Styled, StyledText,
    Subscription, Task, Window, actions, div, prelude::*, px, rgb,
};
use sequelizer_context::Catalog;
use sequelizer_engine::search::{self, Hit};
use sequelizer_engine::{Listing, ObjectKind};
use sequelizer_store::Pin;

use super::explorer::{Explorer, letter, mark};
use crate::db::Connection;
use crate::field::{FieldEvent, TextField};
use crate::theme::size::{RADIUS_LARGE, RADIUS_SMALL, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::popover_shadow;
use crate::units;

actions!(finder, [Up, Down, Pick, PickBeside, Close]);

const CONTEXT: &str = "Finder";

/// The finder's keys. Bound after the text field's own, so Up, Down and
/// Return act on the results while typing.
pub fn bind_keys(cx: &mut App) {
    let typing = Some("Finder > TextField");
    let list = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("up", Up, typing),
        KeyBinding::new("down", Down, typing),
        KeyBinding::new("enter", Pick, typing),
        KeyBinding::new("cmd-enter", PickBeside, typing),
        KeyBinding::new("escape", Close, typing),
        KeyBinding::new("escape", Close, list),
    ]);
}

/// Objects of one kind listed before "and N more".
const PER_KIND: usize = 6;
/// Columns listed.
const COLUMNS: usize = 8;
/// Objects scored before grouping.
const SEARCHED: usize = 200;
/// Recently opened objects kept.
const RECENT: usize = 8;
/// Typing must pause this long before view definitions are searched.
const PAUSE: Duration = Duration::from_millis(250);
/// View definitions are searched for at least this many characters.
const MENTION_FROM: usize = 3;
const ROW: f32 = 26.;

/// What the finder asks of the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum FinderEvent {
    /// Open this object: in the preview tab, or a tab of its own beside.
    Open {
        schema: Box<str>,
        name: Box<str>,
        kind: ObjectKind,
        beside: bool,
    },
    /// The text changed: search view definitions once it pauses.
    Typed,
    Closed,
}

/// An object opened in this window, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Recent {
    schema: Box<str>,
    name: Box<str>,
    kind: ObjectKind,
}

/// One line of the results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Line {
    Caption(SharedString),
    Note(SharedString),
    /// An object, by its index in the listing.
    Object(usize),
    /// A column, by its table's index in the catalog and its own.
    Column {
        table: usize,
        column: usize,
    },
}

impl Line {
    const fn pickable(&self) -> bool {
        matches!(self, Self::Object(_) | Self::Column { .. })
    }
}

/// Views whose definitions mention `query`, as listing indices.
#[derive(Debug, Default)]
struct Mentions {
    query: String,
    found: Vec<usize>,
}

pub(super) struct Finder {
    appearance: Appearance,
    focus: FocusHandle,
    field: Entity<TextField>,
    explorer: Entity<Explorer>,
    recent: Vec<Recent>,
    lines: Vec<Line>,
    selected: Option<usize>,
    mentions: Mentions,
    /// The pending search of view definitions; replacing it drops it.
    searching: Option<Task<()>>,
    scroll: ScrollHandle,
    _field_events: Subscription,
}

impl EventEmitter<FinderEvent> for Finder {}

impl Focusable for Finder {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

impl Finder {
    pub(super) fn new(
        explorer: Entity<Explorer>,
        appearance: Appearance,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = cx.new(|cx| {
            let mut field =
                TextField::new("", cx).with_placeholder("Go to a table, view, function, column…");
            field.set_appearance(appearance, cx);
            field
        });
        let events = cx.subscribe_in(&field, window, |finder, _, event, _, cx| match event {
            FieldEvent::Changed => {
                finder.refresh(cx);
                cx.emit(FinderEvent::Typed);
            }
            FieldEvent::Submit => finder.pick(false, cx),
        });
        Self {
            appearance,
            focus: cx.focus_handle(),
            field,
            explorer,
            recent: Vec::new(),
            lines: Vec::new(),
            selected: None,
            mentions: Mentions::default(),
            searching: None,
            scroll: ScrollHandle::new(),
            _field_events: events,
        }
    }

    /// Opened again: empty, showing pins and recent objects.
    pub(super) fn open(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.mentions = Mentions::default();
        self.searching = None;
        self.field.update(cx, |field, cx| field.set_text(text, cx));
        self.refresh(cx);
        self.field.read(cx).focus_handle(cx).focus(window);
    }

    /// Remembers what the window opened, for the next empty search.
    pub(super) fn opened(&mut self, schema: &str, name: &str, kind: ObjectKind) {
        self.recent
            .retain(|r| !(&*r.schema == schema && &*r.name == name && r.kind == kind));
        self.recent.insert(
            0,
            Recent {
                schema: schema.into(),
                name: name.into(),
                kind,
            },
        );
        self.recent.truncate(RECENT);
    }

    pub(super) fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        self.field
            .update(cx, |field, cx| field.set_appearance(appearance, cx));
        cx.notify();
    }

    fn query(&self, cx: &App) -> String {
        // The finder's own copy: the field changes as the person types.
        self.field.read(cx).text().trim().to_owned()
    }

    /// The results for what is typed now.
    pub(super) fn refresh(&mut self, cx: &mut Context<Self>) {
        let query = self.query(cx);
        let explorer = self.explorer.read(cx);
        let mentions = if self.mentions.query == query {
            &self.mentions.found[..]
        } else {
            &[]
        };
        let lines = results(
            explorer.listing(),
            explorer.catalog(),
            explorer.pins(),
            &self.recent,
            &query,
            mentions,
        );
        self.selected = lines.iter().position(Line::pickable);
        self.lines = lines;
        self.scroll.scroll_to_item(0);
        cx.notify();
    }

    /// Searches view definitions for what is typed, once typing pauses.
    pub(super) fn search_mentions(&mut self, connection: &Connection, cx: &Context<Self>) {
        let query = self.query(cx);
        let (scope, _) = search::split(&query);
        if scope.is_some() || query.chars().count() < MENTION_FROM {
            self.searching = None;
            return;
        }
        // A handle to the connection's task, kept for after the pause.
        let connection = connection.clone();
        let timer = cx.background_executor().timer(PAUSE);
        self.searching = Some(cx.spawn(async move |finder, cx| {
            timer.await;
            let Ok(found) = connection.views_mentioning(&query).await else {
                // Names and columns are still found; definitions just aren't.
                return;
            };
            finder
                .update(cx, |finder, cx| {
                    let listing = finder.explorer.read(cx).listing();
                    let found = found
                        .iter()
                        .filter_map(|(schema, name, kind)| listing.position(schema, name, *kind))
                        .collect();
                    finder.mentions = Mentions { query, found };
                    finder.refresh(cx);
                })
                .ok();
        }));
    }

    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let pickable: Vec<usize> = self
            .lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.pickable())
            .map(|(index, _)| index)
            .collect();
        let now = self
            .selected
            .and_then(|s| pickable.iter().position(|p| *p == s));
        let next = match (now, forward) {
            (None, _) => pickable.first(),
            (Some(at), true) => pickable.get(at + 1).or_else(|| pickable.last()),
            (Some(at), false) => pickable.get(at.saturating_sub(1)),
        };
        if let Some(next) = next {
            self.selected = Some(*next);
            self.scroll.scroll_to_item(*next);
            cx.notify();
        }
    }

    /// Opens the selected line.
    fn pick(&self, beside: bool, cx: &mut Context<Self>) {
        let Some(line) = self.selected.and_then(|s| self.lines.get(s)) else {
            return;
        };
        let explorer = self.explorer.read(cx);
        let Some((schema, name, kind)) = target(explorer.listing(), explorer.catalog(), line)
        else {
            return;
        };
        cx.emit(FinderEvent::Open {
            schema: schema.into(),
            name: name.into(),
            kind,
            beside,
        });
    }

    fn pick_line(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = Some(index);
        self.pick(false, cx);
    }

    // ---- Drawing ----

    fn line(
        &self,
        index: usize,
        line: &Line,
        query: &str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let explorer = self.explorer.read(cx);
        let (listing, catalog) = (explorer.listing(), explorer.catalog());
        match line {
            Line::Caption(text) => div()
                .h(px(ROW))
                .px(px(S3))
                .pt(px(S2))
                .flex()
                .items_center()
                .caption()
                .semibold()
                .text_color(rgb(palette.muted))
                .child(text.clone())
                .into_any_element(),
            Line::Note(text) => div()
                .px(px(S3))
                .py(px(S2))
                .body()
                .text_color(rgb(palette.muted))
                .child(text.clone())
                .into_any_element(),
            Line::Object(at) => {
                let Some(object) = listing.objects().get(*at) else {
                    return div().into_any_element();
                };
                let schema = listing.schema_at(object.schema).map_or("", |s| &*s.name);
                let detail = match (object.rows, &object.detail) {
                    (Some(rows), _) => units::approx_rows(rows),
                    (None, Some(detail)) => detail.to_string(),
                    (None, None) => String::new(),
                };
                let (text, color) = mark(object.kind, palette);
                let (_, name_query) = search::split(query);
                self.row(
                    index,
                    letter(text, color),
                    &[schema],
                    &object.name,
                    name_query,
                    detail,
                    palette,
                    cx,
                )
            }
            Line::Column { table, column } => {
                let Some((found, column)) = catalog.and_then(|c| {
                    let table = c.tables().get(*table)?;
                    Some((table, table.columns.get(*column)?))
                }) else {
                    return div().into_any_element();
                };
                let (_, name_query) = search::split(query);
                self.row(
                    index,
                    letter("c", palette.muted),
                    &[&found.name.schema, &found.name.table],
                    &column.name,
                    name_query,
                    column.type_name.to_string(),
                    palette,
                    cx,
                )
            }
        }
    }

    /// A pickable line: its mark, where it is (faded) and its name with
    /// what matched picked out, and a fact on the right.
    #[expect(clippy::too_many_arguments, reason = "one line's parts")]
    fn row(
        &self,
        index: usize,
        mark: gpui::Div,
        places: &[&str],
        name: &str,
        query: &str,
        detail: String,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let prefix = places.iter().fold(String::new(), |mut prefix, place| {
            prefix.push_str(place);
            prefix.push('.');
            prefix
        });
        let text = format!("{prefix}{name}");
        let faded = HighlightStyle {
            color: Some(rgb(palette.muted).into()),
            ..HighlightStyle::default()
        };
        let found = HighlightStyle {
            color: Some(rgb(palette.accent).into()),
            underline: None,
            ..HighlightStyle::default()
        };
        let highlights: Vec<(Range<usize>, HighlightStyle)> = (!prefix.is_empty())
            .then_some((0..prefix.len(), faded))
            .into_iter()
            .chain(
                search::matched(name, query)
                    .into_iter()
                    .map(|range| (range.start + prefix.len()..range.end + prefix.len(), found)),
            )
            .collect();
        let selected = self.selected == Some(index);
        div()
            .id(("finder-line", index))
            .debug_selector(move || format!("finder-{index}"))
            .h(px(ROW))
            .mx(px(S1))
            .px(px(S2))
            .flex()
            .items_center()
            .gap(px(S2))
            .rounded(px(RADIUS_SMALL))
            .cursor_pointer()
            .when(selected, |d| d.bg(rgb(palette.chip)))
            .hover(|d| d.bg(rgb(palette.hover)))
            .child(mark)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .mono()
                    .text_color(rgb(palette.work_text))
                    .child(StyledText::new(text).with_highlights(highlights)),
            )
            .child(
                div()
                    .flex_none()
                    .mono()
                    .caption()
                    .tabular()
                    .text_color(rgb(palette.muted))
                    .child(detail),
            )
            .on_click(cx.listener(move |finder, _, _, cx| finder.pick_line(index, cx)))
            .into_any_element()
    }
}

impl Render for Finder {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        let query = self.query(cx);
        let lines: Vec<AnyElement> = self
            .lines
            .iter()
            .enumerate()
            .map(|(index, line)| self.line(index, line, &query, palette, cx))
            .collect();
        div()
            .id("finder")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|finder, _: &Up, _, cx| finder.step(false, cx)))
            .on_action(cx.listener(|finder, _: &Down, _, cx| finder.step(true, cx)))
            .on_action(cx.listener(|finder, _: &Pick, _, cx| finder.pick(false, cx)))
            .on_action(cx.listener(|finder, _: &PickBeside, _, cx| finder.pick(true, cx)))
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(FinderEvent::Closed)))
            .occlude()
            .w(px(600.))
            .max_h(px(460.))
            .flex()
            .flex_col()
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.work))
            .shadow(popover_shadow(palette))
            .text_color(rgb(palette.work_text))
            .child(
                div()
                    .p(px(S3))
                    .border_b_1()
                    .border_color(rgb(palette.border))
                    .child(self.field.clone()),
            )
            .child(
                div()
                    .id("finder-lines")
                    .track_scroll(&self.scroll)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .py(px(S1))
                    .children(lines),
            )
            .child(
                div()
                    .px(px(S4))
                    .py(px(S2))
                    .border_t_1()
                    .border_color(rgb(palette.border))
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child("↵ opens · ⌘↵ opens beside · schema.name narrows · esc closes"),
            )
    }
}

// ---- What the results are ----

/// The schema, name and kind a line opens. A column opens its table.
fn target<'a>(
    listing: &'a Listing,
    catalog: Option<&'a Catalog>,
    line: &Line,
) -> Option<(&'a str, &'a str, ObjectKind)> {
    match line {
        Line::Object(at) => {
            let object = listing.objects().get(*at)?;
            let schema = listing.schema_at(object.schema)?;
            Some((&schema.name, &object.name, object.kind))
        }
        Line::Column { table, .. } => {
            let table = catalog?.tables().get(*table)?;
            Some((&table.name.schema, &table.name.table, ObjectKind::Table))
        }
        Line::Caption(_) | Line::Note(_) => None,
    }
}

/// The lines for `query`: with nothing typed, the pinned and recent;
/// otherwise matches grouped by kind, the group with the best match
/// first, then columns, then views whose definitions mention it.
fn results(
    listing: &Listing,
    catalog: Option<&Catalog>,
    pins: &[Pin],
    recent: &[Recent],
    query: &str,
    mentions: &[usize],
) -> Vec<Line> {
    if query.is_empty() {
        return starting(listing, pins, recent);
    }
    let hits = listing.search(query, SEARCHED);
    // Groups of objects by kind, in the order their best match comes.
    let mut groups: Vec<(u32, ObjectKind, Vec<Hit>)> = Vec::new();
    for hit in hits {
        let Some(kind) = listing.objects().get(hit.at).map(|o| o.kind) else {
            continue;
        };
        match groups.iter_mut().find(|(_, k, _)| *k == kind) {
            Some((_, _, list)) => list.push(hit),
            None => groups.push((hit.score, kind, vec![hit])),
        }
    }
    let columns = columns(catalog, query);
    let column_best = columns.first().map(|(score, _, _)| *score);
    let mut lines = Vec::new();
    let mut columns_shown = false;
    let push_columns = |lines: &mut Vec<Line>| {
        lines.push(Line::Caption("Columns".into()));
        lines.extend(columns.iter().map(|(_, table, column)| Line::Column {
            table: *table,
            column: *column,
        }));
    };
    for (best, kind, list) in &groups {
        if !columns_shown && column_best.is_some_and(|c| c < *best) {
            push_columns(&mut lines);
            columns_shown = true;
        }
        let more = list.len().saturating_sub(PER_KIND);
        lines.push(Line::Caption(kind.plural().into()));
        lines.extend(list.iter().take(PER_KIND).map(|hit| Line::Object(hit.at)));
        if more > 0 {
            lines.push(Line::Note(
                format!(
                    "and {} more: type more of the name",
                    units::grouped(u64::try_from(more).unwrap_or(u64::MAX))
                )
                .into(),
            ));
        }
    }
    if !columns_shown && !columns.is_empty() {
        push_columns(&mut lines);
    }
    let shown: Vec<usize> = lines
        .iter()
        .filter_map(|line| match line {
            Line::Object(at) => Some(*at),
            _ => None,
        })
        .collect();
    let mentioned: Vec<Line> = mentions
        .iter()
        .filter(|at| !shown.contains(at))
        .map(|at| Line::Object(*at))
        .collect();
    if !mentioned.is_empty() {
        lines.push(Line::Caption(
            format!("Views that mention “{query}”").into(),
        ));
        lines.extend(mentioned);
    }
    if lines.is_empty() {
        lines.push(Line::Caption(format!("Nothing matches “{query}”").into()));
        match listing.closest(search::split(query).1) {
            Some(at) => {
                lines.push(Line::Note("The closest name:".into()));
                lines.push(Line::Object(at));
            }
            None => lines.push(Line::Note(
                "Every schema, column and view definition was searched.".into(),
            )),
        }
    }
    lines
}

/// Columns whose names hold what was typed (letters in order are too
/// loose among thousands of columns), best first: score, table index,
/// column index. A dotted query narrows by table (or schema.table).
fn columns(catalog: Option<&Catalog>, query: &str) -> Vec<(u32, usize, usize)> {
    let Some(catalog) = catalog else {
        return Vec::new();
    };
    let (scope, name) = search::split(query);
    if name.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<(u32, usize, usize, usize)> = catalog
        .tables()
        .iter()
        .enumerate()
        .filter(|(_, table)| {
            scope.is_none_or(|scope| {
                search::contains(&table.name.table, scope)
                    || search::split(scope).0.is_some_and(|schema| {
                        search::contains(&table.name.schema, schema)
                            && search::contains(&table.name.table, search::split(scope).1)
                    })
            })
        })
        .flat_map(|(t, table)| {
            table
                .columns
                .iter()
                .enumerate()
                .filter_map(move |(c, column)| {
                    let how_well = search::score(&column.name, name).filter(|s| *s <= 3)?;
                    Some((how_well, column.name.len(), t, c))
                })
        })
        .collect();
    found.sort_unstable();
    found.truncate(COLUMNS);
    found
        .into_iter()
        .map(|(score, _, t, c)| (score, t, c))
        .collect()
}

/// With nothing typed: what is pinned, then what was opened lately.
fn starting(listing: &Listing, pins: &[Pin], recent: &[Recent]) -> Vec<Line> {
    let pinned: Vec<usize> = pins
        .iter()
        .filter_map(|pin| listing.position(&pin.schema, &pin.name, pin.kind))
        .collect();
    let lately: Vec<usize> = recent
        .iter()
        .filter_map(|r| listing.position(&r.schema, &r.name, r.kind))
        .filter(|at| !pinned.contains(at))
        .collect();
    let mut lines = Vec::new();
    if !pinned.is_empty() {
        lines.push(Line::Caption("Pinned".into()));
        lines.extend(pinned.into_iter().map(Line::Object));
    }
    if !lately.is_empty() {
        lines.push(Line::Caption("Opened lately".into()));
        lines.extend(lately.into_iter().map(Line::Object));
    }
    if lines.is_empty() {
        lines.push(Line::Note(
            "Type a name. Every schema is searched, with its columns and view definitions.".into(),
        ));
    }
    lines
}

#[cfg(test)]
#[path = "finder_tests.rs"]
mod tests;
