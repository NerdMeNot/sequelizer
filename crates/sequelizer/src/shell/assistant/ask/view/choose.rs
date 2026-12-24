//! Words that could mean several things: the person picks which.

use gpui::{
    Context, Div, IntoElement, ParentElement, Styled, WeakEntity, div, prelude::*, px, rgb,
};
use sequelizer_context::ask::{Meaning, Outcome, Part, Role, Source};

use super::enter;
use crate::shell::assistant::Assistant;
use crate::shell::assistant::ask::{Asking, taken_as};
use crate::theme::Palette;
use crate::theme::size::{RADIUS_LARGE, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind};

/// The least a choice is wide: two stand side by side in a conversation.
const CHOICE: f32 = 240.;

/// The parts with several readings, each a question over its choices.
pub(super) fn choices(
    this: &WeakEntity<Assistant>,
    assistant: &Assistant,
    asking: &Asking,
    palette: &Palette,
) -> Div {
    let parts = asking.reading.parts.iter().enumerate();
    div()
        .flex()
        .flex_col()
        .gap(px(S4))
        .children(parts.filter_map(|(at, part)| {
            let Outcome::Several(meanings) = &part.outcome else {
                return None;
            };
            let cards = meanings.iter().enumerate().map(|(pick, meaning)| {
                let chosen = asking.year_open && meaning.source == Source::YearStart;
                choice(this, assistant, (at, pick), (meaning, chosen), palette)
            });
            Some(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S2 + 2.))
                    .child(div().prose().child(which(part, meanings)))
                    .child(div().flex().flex_wrap().gap(px(S2)).children(cards))
                    .when(asking.year_open && part.role == Role::Time, |d| {
                        d.child(months(this, palette))
                    })
                    .when(asking.doubted.contains(&at), |d| {
                        d.child(div().flex().child(something_else(this, at, palette)))
                    }),
            )
        }))
}

/// "Two columns could mean cost here. Which one?"
fn which(part: &Part, meanings: &[Meaning]) -> String {
    let columns = meanings
        .iter()
        .all(|meaning| matches!(meaning.source, Source::Column { .. }));
    let count = match meanings.len() {
        2 => "Two".to_owned(),
        3 => "Three".to_owned(),
        4 => "Four".to_owned(),
        n => n.to_string(),
    };
    if columns {
        format!(
            "{count} columns could mean “{}” here. Which one?",
            part.words
        )
    } else {
        format!(
            "“{}” could be read {} ways. Which one?",
            part.words,
            count.to_lowercase()
        )
    }
}

/// One reading: what it means, over the column it is.
fn choice(
    this: &WeakEntity<Assistant>,
    assistant: &Assistant,
    (part, pick): (usize, usize),
    (meaning, chosen): (&Meaning, bool),
    palette: &Palette,
) -> impl IntoElement {
    let this = WeakEntity::clone(this);
    let taken = taken_as(meaning);
    let means = means(assistant, meaning);
    let hover = palette.hover_side;
    div()
        .id(("ask-pick", part * 10 + pick))
        .debug_selector(move || format!("ask-pick-{part}-{pick}"))
        .flex_1()
        .min_w(px(CHOICE))
        .px(px(S3 + 2.))
        .py(px(S2 + 2.))
        .flex()
        .flex_col()
        .gap(px(S1 / 2.))
        .rounded(px(RADIUS_LARGE))
        .border_1()
        .border_color(rgb(if chosen {
            palette.accent
        } else {
            palette.border
        }))
        .bg(rgb(palette.work))
        .cursor_pointer()
        .hover(move |d| d.bg(rgb(hover)))
        .child(
            div()
                .medium()
                .child(means.as_deref().unwrap_or(taken).to_owned()),
        )
        .child(
            div()
                .small()
                .text_color(rgb(palette.muted))
                .child(if means.is_some() {
                    taken.to_owned()
                } else {
                    meaning.tip.to_string()
                }),
        )
        .on_click(move |_, _, cx| {
            this.update(cx, |assistant, cx| assistant.pick(part, pick, cx))
                // The window closed meanwhile.
                .ok();
        })
}

/// What a column was described as, where it was.
fn means(assistant: &Assistant, meaning: &Meaning) -> Option<String> {
    let Source::Column { table, column } = &meaning.source else {
        return None;
    };
    let facts = &assistant.session.as_ref()?.grounds.facts;
    let (_, facts) = facts.iter().find(|(name, _)| name == table)?;
    Some(facts.column(column)?.means.as_ref()?.to_string())
}

fn something_else(
    this: &WeakEntity<Assistant>,
    part: usize,
    palette: &Palette,
) -> impl IntoElement {
    let this = WeakEntity::clone(this);
    Button::new(("ask-else", part), "Something else…")
        .kind(Kind::Quiet)
        .render(palette)
        .on_click(move |_, _, cx| {
            this.update(cx, |assistant, cx: &mut Context<Assistant>| {
                assistant.unsure(part, cx);
            })
            // The window closed meanwhile.
            .ok();
        })
}

/// The twelve months, for when the year starts. Kept as a database fact.
fn months(this: &WeakEntity<Assistant>, palette: &Palette) -> impl IntoElement {
    enter(
        "ask-months",
        div()
            .flex()
            .flex_col()
            .gap(px(S1))
            .child(
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child("Our year starts in… (kept for this database)"),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(2.))
                    .children((1..=12u8).map(|month| {
                        let this = WeakEntity::clone(this);
                        let name = sequelizer_context::facts::month_name(month).unwrap_or_default();
                        let short: String = name.chars().take(3).collect();
                        let label: String = short
                            .chars()
                            .enumerate()
                            .map(|(at, c)| if at == 0 { c.to_ascii_uppercase() } else { c })
                            .collect();
                        Button::new(("ask-month", usize::from(month)), label)
                            .kind(Kind::Quiet)
                            .small()
                            .render(palette)
                            .on_click(move |_, _, cx| {
                                this.update(cx, |assistant, cx| assistant.pick_year(month, cx))
                                    .ok();
                            })
                    })),
            ),
    )
}
