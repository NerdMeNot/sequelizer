//! What was changed, and what it gave back: each change's query, held
//! against what it took before, from the readings kept on this Mac.

use gpui::{
    AnyElement, Context, Div, IntoElement, ParentElement, Styled, div, prelude::*, px, relative,
    rgb,
};
use sequelizer_engine::optimise::{Change, Day, compared, since, time_said};

use super::page::{label, page};
use super::{Followed, ForQuery, Optimise, OptimiseEvent};
use crate::assets::Icon;
use crate::shell::flat::{card, nothing};
use crate::theme::Palette;
use crate::theme::size::{HAIR, RADIUS_SMALL, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, tip};
use crate::units;

const CHART: f32 = 120.;
/// The days drawn at most, and the least there are to draw.
const DAYS: usize = 30;
const FEW: usize = 3;

/// How a change turned out: the verdict, and what its query takes now.
struct Turned {
    change: Change,
    now_ms: Option<f64>,
}

impl Followed {
    fn turned(&self) -> Option<Turned> {
        let made = &self.made;
        made.query?;
        let Some((calls, now_ms)) = since(&self.readings, made.at) else {
            return Some(Turned {
                change: Change::TooSoon,
                now_ms: None,
            });
        };
        Some(Turned {
            change: compared(made.before_ms, made.expected_ms, now_ms, calls),
            now_ms: Some(now_ms),
        })
    }

    /// "Made on 18 December."
    fn made_on(&self) -> String {
        let (_, month, day) = units::civil((self.made.at + self.offset).div_euclid(86_400));
        format!("Made on {day} {}.", units::month_name(month))
    }
}

/// What to say of a change, and its label.
fn said(followed: &Followed) -> (String, Option<(&'static str, bool)>) {
    let made = &followed.made;
    let title = made.title.to_string();
    let Some(Turned { change, now_ms }) = followed.turned() else {
        return (title, None);
    };
    let back = now_ms.map(|now| (made.before_ms - now) * made.calls_a_day);
    match (change, back) {
        (Change::TooSoon, _) | (_, None) => (title, Some(("Too soon to say", true))),
        (Change::Kept, Some(back)) => (
            format!("{title}: {} a day back", time_said(back)),
            Some(("Kept its promise", true)),
        ),
        (Change::Less, Some(back)) => (
            format!("{title}: {} a day back", time_said(back)),
            Some(("Less than expected", false)),
        ),
        (Change::DidNothing, _) => (title, Some(("Didn\u{2019}t help", false))),
    }
}

/// The line under it: what was expected, what happened, and when.
fn detail(followed: &Followed) -> String {
    let made = &followed.made;
    let on = followed.made_on();
    if made.query.is_none() {
        return on;
    }
    let expected = time_said((made.before_ms - made.expected_ms) * made.calls_a_day);
    match since(&followed.readings, made.at) {
        Some((_, now)) => format!(
            "{} became {}. Expected {expected} a day. {on}",
            time_said(made.before_ms),
            time_said(now)
        ),
        None => format!(
            "Its query took {} before. Expected {expected} a day. {on}",
            time_said(made.before_ms)
        ),
    }
}

impl Optimise {
    pub(super) fn done_page(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let said = "What you changed, and what it gave back.";
        if self.made.is_empty() {
            let none = nothing(
                "Nothing changed yet".to_owned(),
                "A change you run from here is followed for a week: what its query took before, \
                 what it takes after, and whether it was worth it.",
                palette,
            );
            return page(
                "optimise-done-page",
                "Done",
                said,
                Vec::new(),
                vec![none],
                palette,
            )
            .into_any_element();
        }
        let cards = self.made.iter().enumerate().map(|(at, followed)| {
            Self::followed_card(at, followed, palette, cx).into_any_element()
        });
        page(
            "optimise-done-page",
            "Done",
            said,
            Vec::new(),
            cards.collect(),
            palette,
        )
        .into_any_element()
    }

    fn followed_card(at: usize, followed: &Followed, palette: &Palette, cx: &Context<Self>) -> Div {
        let (title, word) = said(followed);
        let didnt = followed
            .turned()
            .is_some_and(|turned| turned.change == Change::DidNothing);
        let undo = followed.made.undo.as_ref().filter(|_| didnt).map(|undo| {
            // The press's own copies.
            let sql = format!("-- {} It didn\u{2019}t help.\n{undo}", followed.made_on());
            let title = format!("Undo: {}", followed.made.title);
            Button::new(("undo-made", at), "Open the SQL to undo it")
                .icon(Icon::Code)
                .render(palette)
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(OptimiseEvent::Open(Box::new(ForQuery {
                        sql: sql.clone(), // may be pressed again
                        title: title.clone().into(),
                        note: "Puts it back as it was before.".into(),
                        table: None,
                        makes: None,
                        rewrites: None,
                    })));
                }))
        });
        let days = followed.days();
        let days = days.get(days.len().saturating_sub(DAYS)..).unwrap_or(&days);
        let made_day = (followed.made.at + followed.offset).div_euclid(86_400);
        card(palette)
            .debug_selector(move || format!("made-{at}"))
            .p(px(S4))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(S2))
                                    .child(div().title().truncate().child(title))
                                    .children(word.map(|(word, good)| label(word, good, palette))),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_color(rgb(palette.muted))
                                    .child(detail(followed)),
                            ),
                    )
                    .children(undo),
            )
            .when(days.len() >= FEW, |d| {
                d.child(chart(days, made_day, palette))
            })
    }
}

/// Milliseconds each time, a bar a day: before the change quiet, since
/// it in the accent.
fn chart(days: &[Day], made: i64, palette: &Palette) -> Div {
    let most = days.iter().map(|day| day.mean_ms).fold(0., f64::max);
    let bars = days.iter().enumerate().map(|(at, day)| {
        let (_, month, date) = units::civil(day.day);
        let said = format!(
            "{date} {}: {} each time, {}",
            units::month_name(month),
            time_said(day.mean_ms),
            units::count(day.calls, "time", "times")
        );
        let ink = if day.day < made {
            palette.strong
        } else {
            palette.accent
        };
        div()
            .flex_1()
            .max_w(px(36.))
            .h_full()
            .flex()
            .flex_col()
            .justify_end()
            .id(("followed-day", at))
            .tooltip(tip(said, None))
            .child(
                div()
                    .w_full()
                    .min_h(px(2.))
                    .h(relative(units::fraction_of(day.mean_ms, most)))
                    .rounded_t(px(RADIUS_SMALL))
                    .bg(rgb(ink)),
            )
    });
    let dates = days.iter().map(|day| {
        let (_, _, date) = units::civil(day.day);
        div()
            .flex_1()
            .max_w(px(36.))
            .text_center()
            .child(date.to_string())
    });
    div()
        .mt(px(S4))
        .child(
            div()
                .small()
                .text_color(rgb(palette.muted))
                .child(format!("Each time, by day, up to {}", time_said(most))),
        )
        .child(
            div()
                .mt(px(S2))
                .h(px(CHART))
                .flex()
                .items_end()
                .gap(px(HAIR))
                .border_b_1()
                .border_color(rgb(palette.strong))
                .children(bars),
        )
        .child(
            div()
                .pt(px(S1))
                .flex()
                .gap(px(HAIR))
                .micro()
                .tabular()
                .text_color(rgb(palette.muted))
                .children(dates),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use sequelizer_engine::optimise::Made;

    const DAY: i64 = 86_400;

    fn followed(now_ms: f64) -> Followed {
        let readings = (0..6u32).scan((0, 0.), |total, day| {
            let ms = if day < 3 { 31. } else { now_ms };
            total.0 += 1_000;
            total.1 += ms * 1_000.;
            Some((i64::from(day) * DAY, total.0, total.1))
        });
        Followed {
            readings: readings.collect(),
            offset: 0,
            made: Made {
                title: "Index orders by customer".into(),
                at: 2 * DAY + 60,
                query: Some(7),
                before_ms: 31.,
                expected_ms: 0.4,
                calls_a_day: 90_000.,
                ..Made::default()
            },
        }
    }

    #[test]
    fn a_change_is_said_by_what_it_gave_back() {
        let label = |followed: &Followed| said(followed).1.unwrap().0;
        let kept = followed(0.5);
        assert_eq!(label(&kept), "Kept its promise");
        assert_eq!(said(&kept).0, "Index orders by customer: 46 min a day back");
        assert_eq!(
            detail(&kept),
            "31 ms became 0.5 ms. Expected 46 min a day. Made on 3 Jan."
        );
        assert_eq!(label(&followed(31.)), "Didn\u{2019}t help");
        assert_eq!(label(&followed(20.)), "Less than expected");
        let soon = Followed {
            readings: Vec::new(),
            ..followed(1.)
        };
        assert_eq!(label(&soon), "Too soon to say");
    }

    #[test]
    fn a_change_with_no_query_only_says_when() {
        let vacuumed = Followed {
            made: Made {
                title: "Vacuum payments".into(),
                at: 2 * DAY,
                ..Made::default()
            },
            readings: Vec::new(),
            offset: 0,
        };
        assert_eq!(said(&vacuumed), ("Vacuum payments".to_owned(), None));
        assert_eq!(detail(&vacuumed), "Made on 3 Jan.");
    }
}
