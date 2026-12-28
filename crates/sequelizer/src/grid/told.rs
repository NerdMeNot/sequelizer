//! What is known of a result's columns: a code's name beside its value,
//! and a card under a column's header saying what the column means.

use gpui::{
    AnyElement, Context, Div, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, anchored, deferred, div,
    prelude::FluentBuilder as _, px, rgb,
};
use sequelizer_context::Name;

use super::{ResultEvent, ResultGrid, State};
use crate::theme::Palette;
use crate::theme::size::{S1, S2, S3};
use crate::theme::ty::Type as _;
use crate::ui::menu_panel;

/// The card's width.
const CARD: f32 = 280.;
/// Codes a card lists; the rest are on the table's Meaning tab.
const CODES: usize = 12;

/// The longest a column's codes may be, in characters, to need a name
/// beside them.
const TERSE: usize = 3;

/// What is known of one column of the result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Told {
    /// Whose column it is, and its own name there.
    pub table: Name,
    pub column: Box<str>,
    pub type_name: SharedString,
    pub means: Option<SharedString>,
    /// Each coded value and what it means.
    pub codes: Vec<(Box<str>, SharedString)>,
    /// How sure that is, and of what kind the column is.
    pub sure: SharedString,
}

impl Told {
    /// What `value` is called, short enough to stand beside it: "test,
    /// leave out" is "test". Codes that are words already say it.
    pub(super) fn called(&self, value: &str) -> Option<&str> {
        if self
            .codes
            .iter()
            .any(|(code, _)| code.chars().count() > TERSE)
        {
            return None;
        }
        let (_, means) = self.codes.iter().find(|(code, _)| **code == *value)?;
        means.split(',').next().map(str::trim)
    }
}

impl ResultGrid {
    /// What is known of each of the result's columns, by its place.
    pub fn tell(&mut self, told: Vec<Option<Told>>, cx: &mut Context<Self>) {
        if self.told != told {
            self.told = told;
            // SEQUELIZER_DEV_TOLD=<n> opens the nth column's card, from 0,
            // for screenshots. For development, never in normal use.
            let dev = crate::switches::var("SEQUELIZER_DEV_TOLD").ok();
            self.telling = self
                .telling
                .or_else(|| dev?.parse().ok())
                .filter(|&column| self.told_of(column).is_some());
            cx.notify();
        }
    }

    pub(super) fn told_of(&self, column: usize) -> Option<&Told> {
        self.told.get(column)?.as_ref()
    }

    /// The card under a pressed header.
    pub(super) fn told_card(&self, palette: &Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let column = self.telling?;
        let told = self.told_of(column)?;
        let State::Rows(rows) = &self.state else {
            return None;
        };
        let at = rows.layout.as_ref()?.under_header(column, rows.scroll);
        let muted = rgb(palette.muted);
        let line = |(value, means): &(Box<str>, SharedString)| -> Div {
            div()
                .flex()
                .items_start()
                .gap(px(S2))
                .child(
                    div()
                        .min_w(px(20.))
                        .flex_none()
                        .mono()
                        .child(value.to_string()),
                )
                // A shared string: a cheap reference.
                .child(div().min_w_0().child(means.clone()))
        };
        let more = told.codes.len().saturating_sub(CODES);
        let edit = div()
            .id("told-edit")
            .debug_selector(|| "told-edit".to_owned())
            .cursor_pointer()
            .small()
            .text_color(rgb(palette.accent))
            .child("Edit")
            .on_click(cx.listener(move |grid, _, _, cx| {
                if let Some(told) = grid.told_of(column) {
                    // The event's own copies.
                    let event = ResultEvent::Meaning(told.table.clone(), told.column.clone());
                    cx.emit(event);
                }
                grid.telling = None;
                cx.notify();
            }));
        let card = menu_panel(palette)
            .id("told")
            .debug_selector(|| "told".to_owned())
            .occlude()
            .w(px(CARD))
            .p(px(S3))
            .gap(px(S2))
            .on_mouse_down_out(cx.listener(|grid, _, _, cx| {
                grid.telling = None;
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(div().mono().truncate().child(told.column.to_string()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .small()
                            .text_color(muted)
                            .child(told.type_name.clone()),
                    )
                    .child(edit),
            )
            .children(told.means.clone().map(|means| div().child(means)))
            .when(!told.codes.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(S1))
                        .children(told.codes.iter().take(CODES).map(line))
                        .children((more > 0).then(|| {
                            div()
                                .small()
                                .text_color(muted)
                                .child(format!("{more} more"))
                        })),
                )
            })
            .child(
                div()
                    .pt(px(S2))
                    .border_t_1()
                    .border_color(rgb(palette.line))
                    .small()
                    .text_color(muted)
                    .child(told.sure.clone()),
            );
        Some(
            deferred(anchored().position(at).snap_to_window().child(card))
                .with_priority(1)
                .into_any_element(),
        )
    }
}
