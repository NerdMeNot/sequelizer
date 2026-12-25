//! What a turn did, step by step, and the quiet strips under an answer:
//! shared by every kind of turn, so they all read alike.

use gpui::{
    App, ClickEvent, Div, ElementId, IntoElement, ParentElement, SharedString, Styled, Window, div,
    prelude::*, px, rgb,
};

use super::view::shimmer;
use crate::assets::Icon;
use crate::theme::Palette;
use crate::theme::size::{ICON_SMALL, RADIUS_LARGE, S1, S2, S3, TIGHT};
use crate::theme::ty::Type as _;
use crate::ui::icon;

/// The room a step's mark takes.
const MARK: f32 = 16.;
/// How far the opened steps stand in from the line that opens them.
const RULE: f32 = 7.;

/// Where a step is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum At {
    Waiting,
    Now,
    Done,
}

/// A step of a turn still at work: a tick once it is done, a ring while it
/// goes on, its words shining.
pub(super) fn step(
    id: impl Into<ElementId>,
    at: At,
    said: impl Into<SharedString>,
    palette: &Palette,
) -> Div {
    let said = said.into();
    let mark = div()
        .size(px(MARK))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .map(|d| match at {
            At::Done => d.bg(rgb(palette.accent)).child(icon(
                Icon::Check,
                ICON_SMALL - 3.,
                palette.on_accent,
            )),
            At::Now => d.border_2().border_color(rgb(palette.accent)),
            At::Waiting => d.border_1().border_color(rgb(palette.strong)),
        });
    let words = match at {
        At::Now => shimmer(id, said, palette),
        At::Waiting => div()
            .text_color(rgb(palette.muted))
            .child(said)
            .into_any_element(),
        At::Done => div().child(said).into_any_element(),
    };
    div()
        .flex()
        .items_center()
        .gap(px(S2))
        .child(mark)
        .child(div().flex_1().min_w_0().tabular().child(words))
}

/// "Worked for 4 s · 5 steps", pressed to see them.
pub(super) fn worked(
    id: impl Into<ElementId>,
    said: String,
    open: bool,
    palette: &Palette,
    on_press: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let turned = if open {
        0.
    } else {
        -std::f32::consts::FRAC_PI_2
    };
    let strong = palette.work_text;
    div()
        .id(id)
        .h(px(24.))
        .flex()
        .items_center()
        .gap(px(S1))
        .small()
        .tabular()
        .text_color(rgb(palette.muted))
        .cursor_pointer()
        .hover(move |d| d.text_color(rgb(strong)))
        .child(said)
        .child(
            icon(Icon::ChevronDown, ICON_SMALL - 2., palette.muted)
                .with_transformation(gpui::Transformation::rotate(gpui::radians(turned))),
        )
        .on_click(on_press)
}

/// The steps once opened, beside a rule.
pub(super) fn opened(palette: &Palette) -> Div {
    div()
        .ml(px(RULE))
        .pl(px(S3))
        .border_l_1()
        .border_color(rgb(palette.border))
        .flex()
        .flex_col()
        .gap(px(S1))
        .small()
        .tabular()
        .text_color(rgb(palette.muted))
}

/// One quiet line on the accent's own ground: something kept, or guessed.
pub(super) fn strip(mark: Icon, said: SharedString, palette: &Palette) -> Div {
    strip_on(palette.dock, (mark, palette.accent), said)
}

/// A line that something went wrong, and what to do about it.
pub(super) fn trouble_strip(said: SharedString, palette: &Palette) -> Div {
    strip_on(palette.pending, (Icon::Alert, palette.warning), said)
}

fn strip_on(ground: u32, (mark, ink): (Icon, u32), said: SharedString) -> Div {
    div()
        .min_h(px(44.))
        .pl(px(S3))
        .pr(px(S2))
        .py(px(TIGHT))
        .flex()
        .items_center()
        .gap(px(S2))
        .rounded(px(RADIUS_LARGE))
        .bg(rgb(ground))
        .child(icon(mark, ICON_SMALL, ink))
        .child(div().flex_1().min_w_0().child(said))
}
