//! An answer that is a figure or a few: large, each with its change since
//! the period before when that was read.

use gpui::{Div, InteractiveElement, ParentElement, SharedString, Styled, div, px, rgb};

use crate::charts::{Press, Pressed, pressable};
use crate::shell::assistant::ask::Ran;
use crate::theme::Palette;
use crate::theme::size::{RADIUS, S4};
use crate::theme::ty::Type as _;
use crate::units::figure_of;

/// One to three figures, large, each with its change since the period
/// before when that was read; `press` answers a press on one.
pub(super) fn figures(
    id: &str,
    figures: &[(Box<str>, Box<str>)],
    (ran, press): (&Ran, &Press),
    palette: &Palette,
) -> Div {
    let hover = palette.hover;
    let changes = ran.changes();
    let before = ran.before.as_ref().map(|b| &*b.said);
    div()
        .flex()
        .gap(px(S4 * 2.))
        .children(figures.iter().enumerate().map(|(at, (name, value))| {
            let change = changes
                .get(at)
                .copied()
                .flatten()
                .zip(before)
                .map(|(change, before)| change_said(change, before));
            let shown = value
                .trim()
                .parse::<f64>()
                .map_or_else(|_| value.to_string(), |value| figure_of(name, value));
            let one = div()
                .id(SharedString::from(format!("{id}-{at}")))
                .rounded(px(RADIUS))
                .hover(move |d| d.bg(rgb(hover)));
            let of = Pressed::Cell { row: 0, column: at };
            pressable(one, of, Some(press))
                .flex()
                .flex_col()
                .child(div().figure().child(shown))
                .child(heading(&said(name), palette))
                .children(change.map(|c| heading(&c, palette).tabular()))
        }))
}

/// "up 8.2 % on 1 Oct – 31 Oct": said plainly, as up isn't always good.
fn change_said(change: f64, before: &str) -> String {
    let way = if change >= 0. { "up" } else { "down" };
    format!("{way} {:.1} % on {before}", change.abs())
}

fn heading(text: &str, palette: &Palette) -> Div {
    div()
        .caption()
        .text_color(rgb(palette.muted))
        .child(text.to_owned())
}

fn said(column: &str) -> String {
    column.replace('_', " ")
}
