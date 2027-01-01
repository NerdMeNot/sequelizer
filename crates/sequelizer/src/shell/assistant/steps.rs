//! What a turn did, step by step, and the quiet strips under an answer:
//! shared by every kind of turn, so they all read alike.

use gpui::{
    App, ClickEvent, Div, ElementId, IntoElement, ParentElement, SharedString, Styled, Window, div,
    prelude::*, px, rgb,
};

use super::view::shimmer;
use crate::assets::Icon;
use crate::shell::CopyConversation;
use crate::theme::Palette;
use crate::theme::size::{ICON_SMALL, RADIUS_LARGE, S1, S2, S3, TIGHT};
use crate::theme::ty::Type as _;
use crate::ui::icon;
use crate::units;

/// The room a step's mark takes.
const MARK: f32 = 16.;
/// A ring's own size in it.
const RING: f32 = 10.;
/// How far the opened steps stand in from the line that opens them.
const RULE: f32 = 7.;

/// Where a step is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum At {
    Waiting,
    Now,
    Done,
}

/// A step of a long piece of work: a quiet tick once it is done, a ring
/// while it goes on, its words shining.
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
            At::Done => d.child(icon(Icon::Check, ICON_SMALL, palette.muted)),
            At::Now => d.child(ring(palette.accent)),
            At::Waiting => d.child(ring(palette.strong)),
        });
    let words = match at {
        At::Now => shimmer(id, said, palette),
        At::Waiting | At::Done => div()
            .text_color(rgb(palette.muted))
            .child(said)
            .into_any_element(),
    };
    div()
        .small()
        .flex()
        .items_center()
        .gap(px(S2))
        .child(mark)
        .child(div().flex_1().min_w_0().tabular().child(words))
}

fn ring(ink: u32) -> Div {
    div()
        .size(px(RING))
        .rounded_full()
        .border_1()
        .border_color(rgb(ink))
}

/// The one line over an answer, pressed to see the steps it took: "Worked
/// for 4 s", or while it works what it does now, its words shining, and
/// for how long. It is as tall either way, so nothing moves as it ends.
pub(super) enum Line {
    Now(SharedString, Option<u64>),
    Worked(String),
}

pub(super) fn line(
    id: (&'static str, usize),
    said: Line,
    open: bool,
    palette: &Palette,
    on_press: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let said = match said {
        Line::Now(now, secs) => div()
            .flex()
            .gap(px(S1))
            .child(shimmer(("working", id.1), now, palette))
            .children(secs.map(units::secs_said)),
        Line::Worked(said) => div().child(said),
    };
    let turned = if open {
        0.
    } else {
        -std::f32::consts::FRAC_PI_2
    };
    let strong = palette.work_text;
    div()
        .id(id)
        .debug_selector(move || format!("{}-{}", id.0, id.1))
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

/// How long an answer worked; its steps where that was no time at all.
pub(super) fn worked_for(secs: u64, steps: usize) -> String {
    match secs {
        0 => units::count(u64::try_from(steps).unwrap_or(u64::MAX), "step", "steps"),
        secs => format!("Worked for {}", units::secs_said(secs)),
    }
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

/// Under the steps once they are all there: what they cost in all, and the
/// way to hand them to someone who can look into them.
pub(super) fn in_all(index: usize, receipt: &str, first: Option<&str>, palette: &Palette) -> Div {
    let strong = palette.work_text;
    div()
        .flex()
        .justify_between()
        .gap(px(S3))
        .child(div().when(!receipt.is_empty(), |d| {
            d.child(first.map_or_else(
                || format!("{receipt} in all"),
                |first| format!("{receipt} in all: {first}"),
            ))
        }))
        .child(
            div()
                .id(("steps-debug", index))
                .debug_selector(move || format!("steps-debug-{index}"))
                .cursor_pointer()
                .hover(move |d| d.text_color(rgb(strong)))
                .child("Copy for debugging\u{2026}")
                .on_click(|_, window, cx| {
                    window.dispatch_action(Box::new(CopyConversation), cx);
                }),
        )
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
