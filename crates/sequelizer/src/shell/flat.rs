//! Lists of facts as every page draws them: a quiet band of column names
//! over rows parted by hairlines, straight on the page, with no box
//! around them; and the plain card for the few things that need one.

use gpui::{
    AnyElement, Div, Entity, IntoElement, ParentElement, SharedString, Styled, div, prelude::*, px,
    rgb,
};

use crate::assets::Icon;
use crate::field::TextField;
use crate::sideways::across;
use crate::theme::Palette;
use crate::theme::size::{FLAT_ROW, ICON, LIST_ROW, RADIUS, RADIUS_LARGE, S1, S2, S3, S4, S6};
use crate::theme::ty::Type as _;
use crate::ui::icon;

/// A white card on the tab's ground.
pub(in crate::shell) fn card(palette: &Palette) -> Div {
    div()
        .flex_none()
        .bg(rgb(palette.work))
        .border_1()
        .border_color(rgb(palette.border))
        .rounded(px(RADIUS_LARGE))
        .overflow_hidden()
}

/// A column of a card's table: fixed width or a share of what's left.
#[derive(Debug, Clone, Copy)]
pub(in crate::shell) struct Col {
    label: &'static str,
    width: Option<f32>,
    right: bool,
}

pub(in crate::shell) const fn fixed(label: &'static str, width: f32) -> Col {
    Col {
        label,
        width: Some(width),
        right: false,
    }
}

pub(in crate::shell) const fn grow(label: &'static str) -> Col {
    Col {
        label,
        width: None,
        right: false,
    }
}

pub(in crate::shell) const fn right(label: &'static str, width: f32) -> Col {
    Col {
        label,
        width: Some(width),
        right: true,
    }
}

/// The narrowest a growing column gets: past it, the list scrolls
/// sideways rather than squeeze it to nothing.
const GROW_MIN: f32 = 160.;
/// The space inside a cell, left and right.
const CELL: f32 = 10.;

fn cell(col: Col) -> Div {
    let d = div().px(px(CELL)).overflow_hidden().flex().items_center();
    let d = match col.width {
        Some(width) => d.w(px(width)).flex_none(),
        None => d.flex_1().min_w(px(GROW_MIN)),
    };
    if col.right { d.justify_end() } else { d }
}

/// The list: its columns' names, a row per item, and under it, only
/// where the figures need it, a line saying where they come from.
pub(in crate::shell) fn flat_table(
    cols: &[Col],
    rows: Vec<Vec<AnyElement>>,
    note: Option<String>,
    palette: &Palette,
) -> AnyElement {
    flat_table_lit(cols, rows, None, note, palette)
}

/// [`flat_table`] with the row at `lit` tinted: the one the person was
/// sent to.
pub(in crate::shell) fn flat_table_lit(
    cols: &[Col],
    rows: Vec<Vec<AnyElement>>,
    lit: Option<usize>,
    note: Option<String>,
    palette: &Palette,
) -> AnyElement {
    let line = || {
        div()
            .h(px(FLAT_ROW))
            .flex()
            .items_center()
            .border_b_1()
            .border_color(rgb(palette.line))
    };
    let head = line()
        .bg(rgb(palette.stripe))
        .small()
        .medium()
        .text_color(rgb(palette.muted))
        .children(cols.iter().map(|col| {
            let label = col.label;
            cell(*col)
                .debug_selector(move || format!("col-{label}"))
                .child(div().truncate().child(label))
        }));
    let rows = rows.into_iter().enumerate().map(|(at, cells)| {
        line()
            .when(lit == Some(at), |d| d.bg(rgb(palette.dock)))
            .children(
                cols.iter()
                    .zip(cells)
                    .map(|(col, content)| cell(*col).child(content)),
            )
    });
    // As wide as its columns need: on a narrower page (the assistant open
    // beside it) it scrolls sideways instead of cutting columns off.
    let least = cols
        .iter()
        .map(|col| col.width.unwrap_or(GROW_MIN))
        .sum::<f32>();
    let labels: Vec<_> = cols.iter().map(|col| col.label).collect();
    let id = SharedString::from(format!("flat-{}", labels.join("|")));
    div()
        .flex_none()
        .child(across(
            id,
            div().child(
                div()
                    .min_w(px(least))
                    .flex()
                    .flex_col()
                    .child(head)
                    .children(rows),
            ),
        ))
        .children(note.map(|note| {
            div()
                .px(px(CELL))
                .pt(px(S2))
                .caption()
                .text_color(rgb(palette.muted))
                .child(note)
        }))
        .into_any_element()
}

/// Code in a cell: a name, a type, a definition.
pub(in crate::shell) fn code(text: impl Into<SharedString>, ink: u32) -> AnyElement {
    div()
        .mono()
        .truncate()
        .text_color(rgb(ink))
        .child(text.into())
        .into_any_element()
}

/// Words in a cell.
pub(in crate::shell) fn words(text: impl Into<SharedString>, ink: u32) -> AnyElement {
    div()
        .small()
        .truncate()
        .text_color(rgb(ink))
        .child(text.into())
        .into_any_element()
}

/// A figure in a cell, one width per digit.
pub(in crate::shell) fn figure(text: impl Into<SharedString>, ink: u32) -> AnyElement {
    div()
        .small()
        .tabular()
        .truncate()
        .text_color(rgb(ink))
        .child(text.into())
        .into_any_element()
}

/// Said instead of a list when there is nothing to list.
pub(in crate::shell) fn nothing(
    title: String,
    words: &'static str,
    palette: &Palette,
) -> AnyElement {
    div()
        .py(px(S6))
        .flex()
        .flex_col()
        .gap(px(S2))
        .child(
            div()
                .title()
                .text_color(rgb(palette.work_text))
                .child(title),
        )
        .child(
            div()
                .prose()
                .max_w(px(560.))
                .text_color(rgb(palette.muted))
                .child(words),
        )
        .into_any_element()
}

/// A row of the list beside the rail, to be filled from the left: every
/// section's list draws its things on these.
pub(super) fn list_row(palette: &Palette) -> Div {
    div()
        .w_full()
        .h(px(LIST_ROW))
        .flex_none()
        .px(px(S2))
        .flex()
        .items_center()
        .gap(px(S2))
        .rounded(px(RADIUS))
        .text_color(rgb(palette.tree_text))
}

/// The search over a list, and a heading above some of its rows.
pub(super) fn list_search(search: &Entity<TextField>) -> Div {
    div()
        .flex_none()
        .px(px(S2))
        .pt(px(S1))
        .pb(px(S2))
        // An entity handle is a cheap reference.
        .child(search.clone())
}

pub(super) fn list_heading(words: impl Into<SharedString>, palette: &Palette) -> Div {
    div()
        .px(px(S2))
        .pt(px(S3))
        .pb(px(S1))
        .small()
        .text_color(rgb(palette.muted))
        .child(words.into())
}

/// The first row of a section's list: makes one more, and says so.
pub(super) fn begin_row(
    id: &'static str,
    words: &'static str,
    palette: &Palette,
) -> gpui::Stateful<Div> {
    list_row(palette)
        .id(id)
        .debug_selector(move || id.to_owned())
        .cursor_pointer()
        .hover(|s| s.bg(rgb(palette.hover_side)))
        .child(icon(Icon::Plus, ICON, palette.quiet_ink))
        .child(words)
}

/// A list with nothing in it: what it is for, in a sentence or two.
pub(super) fn list_empty(title: &'static str, detail: &'static str, palette: &Palette) -> Div {
    div()
        .px(px(S4))
        .pt(px(S2))
        .flex()
        .flex_col()
        .gap(px(S1))
        .child(div().medium().child(title))
        .child(div().small().text_color(rgb(palette.muted)).child(detail))
}
