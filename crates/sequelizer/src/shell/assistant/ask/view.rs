//! How an answer read in phases draws: brief by design. The reading is one
//! row of chips; the trail one line until opened; the query a few lines;
//! the answer a sentence and the rows. Each card comes in once, rising a
//! few pixels as it fades in, and nothing moves after.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, Context, Div, ElementId, IntoElement, ParentElement,
    SharedString, Styled, WeakEntity, div, ease_out_quint, prelude::*, px, rgb,
};
use sequelizer_context::ask::shape::Shape;
use sequelizer_context::ask::{Outcome, Part, Role, Source};

mod overview;
mod shape;

use super::{Asking, Face, Guess, Phase, Ran, taken_as};
use crate::assets::Icon;
use crate::markdown;
use crate::shell::assistant::describe::view::strip;
use crate::shell::assistant::{Assistant, AssistantEvent, Turn};
use crate::shell::run_bar::save_button;
use crate::theme::Palette;
use crate::theme::size::{ICON, ICON_SMALL, RADIUS, RADIUS_SMALL, S1, S2, S3};
use crate::theme::ty::Type;
use crate::ui::{Button, Kind, button_shadow, icon, tip};

/// The query's lines shown before "Show all".
const SQL_LINES: usize = 8;

/// The rows shown in the panel; Open in a query tab has the rest.
const ROWS: usize = 8;

/// The columns shown; the rest are a query tab away.
const COLUMNS: usize = 6;

/// How long a card takes to come in.
const ENTER: Duration = Duration::from_millis(240);

/// Something new in the conversation comes in: it fades in as it rises six
/// pixels into place, once. Its place is kept from the first frame, so
/// nothing around it moves.
pub(in crate::shell::assistant) fn enter(id: impl Into<ElementId>, card: Div) -> impl IntoElement {
    card.relative().with_animation(
        id,
        Animation::new(ENTER).with_easing(ease_out_quint()),
        |card, t| card.opacity(t).top(px((1. - t) * 6.)),
    )
}

/// Chips that come in one after another: each starts `step` later.
fn stagger(at: usize, card: Div, id: impl Into<ElementId>) -> impl IntoElement {
    const STEP: f32 = 0.06;
    let lead = STEP * f32::from(u16::try_from(at).unwrap_or(u16::MAX).min(8));
    let whole = ENTER.as_secs_f32() + lead;
    let ease = ease_out_quint();
    card.relative().with_animation(
        id,
        Animation::new(Duration::from_secs_f32(whole)),
        move |card, t| {
            let own = ((t * whole - lead) / ENTER.as_secs_f32()).clamp(0., 1.);
            let eased = ease(own);
            card.opacity(eased).top(px((1. - eased) * 4.))
        },
    )
}

/// A turn read in phases, in the panel and the thread tab.
pub(in crate::shell::assistant) fn asking_view(
    this: &WeakEntity<Assistant>,
    assistant: &Assistant,
    index: usize,
    asking: &Asking,
    palette: &Palette,
    (newest, again): (bool, Option<Div>),
) -> Div {
    let key = index * 100;
    let working = asking.working();
    div()
        .flex()
        .flex_col()
        .gap(px(S2))
        .when(!asking.reading.parts.is_empty(), |d| {
            d.child(reading_row(
                this,
                asking,
                (key, newest && !working),
                palette,
            ))
        })
        .when(!asking.trail.is_empty(), |d| {
            d.child(trail(this, (index, asking), again, palette))
        })
        .when(working, |d| {
            d.child(working_line(asking.phase, key, palette))
        })
        .when(newest && asking.phase == Phase::Choosing, |d| {
            d.child(enter(("ask-choose", key), choices(this, asking, palette)))
        })
        .when(newest && asking.phase == Phase::Missing, |d| {
            d.child(enter(
                ("ask-missing", key),
                missing(this, assistant, asking, palette),
            ))
        })
        .when(asking.sql.is_some() && asking.ran.is_none(), |d| {
            d.child(enter(
                ("ask-permit", key),
                permit(this, assistant, index, asking, palette, newest),
            ))
        })
        .when(!asking.summary.is_empty(), |d| {
            d.child(markdown::view(&asking.summary, 0, palette))
        })
        .children(
            (newest && matches!(asking.phase, Phase::Ready | Phase::Done))
                .then(|| guess(this, key, asking, palette))
                .flatten(),
        )
        .children(asking.overview.as_ref().map(|profiled| {
            enter(
                ("ask-overview", key),
                overview::overview_view(this, key, profiled, palette),
            )
        }))
        .children(asking.ran.as_ref().map(|ran| {
            let question = asked(&assistant.turns, index);
            enter(
                ("ask-rows", key),
                answer_card(
                    this,
                    (index, question),
                    (asking, ran),
                    assistant.dialect(),
                    palette,
                ),
            )
        }))
        .children(asking.why.as_ref().map(|why| {
            div()
                .flex()
                .items_start()
                .gap(px(S1))
                .small()
                .text_color(rgb(palette.danger))
                .child(icon(Icon::Alert, ICON_SMALL, palette.danger))
                .child(div().flex_1().min_w_0().child(why.to_string()))
        }))
}

/// A word whose meaning was guessed, said beside the answer, to agree with
/// or change: one line, one guess at a time. Once agreed with, what came
/// of it stays in its place.
fn guess(
    this: &WeakEntity<Assistant>,
    key: usize,
    asking: &Asking,
    palette: &Palette,
) -> Option<Div> {
    let Some((at, part, meaning)) = asking.reading.guessed() else {
        let Guess::Agreed(agreed) = &asking.guess else {
            return None;
        };
        return Some(strip(Icon::Check, agreed.to_string().into(), palette));
    };
    let why_shown = asking.guess == Guess::Why;
    let said = if why_shown {
        meaning.tip.to_string()
    } else {
        format!(
            "I took “{}” as {}. That is a guess.",
            part.words,
            taken_as(meaning)
        )
    };
    let press = |id: &'static str,
                 label: &'static str,
                 does: fn(&mut Assistant, usize, &mut Context<Assistant>)| {
        let this = WeakEntity::clone(this);
        (
            Button::new((id, key), label),
            move |_: &gpui::ClickEvent, _: &mut gpui::Window, cx: &mut gpui::App| {
                this.update(cx, |assistant, cx| does(assistant, at, cx))
                    .ok();
            },
        )
    };
    let (why, on_why) = press(
        "guess-why",
        if why_shown { "Back" } else { "Why" },
        |assistant, _, cx| assistant.show_why(cx),
    );
    let (no, on_no) = press("guess-no", "No…", Assistant::doubt);
    let (yes, on_yes) = press("guess-yes", "That's right", Assistant::agree);
    Some(
        strip(Icon::Sparkle, said.into(), palette)
            .child(why.kind(Kind::Quiet).render(palette).on_click(on_why))
            .child(
                no.render(palette)
                    .debug_selector(|| "guess-no".to_owned())
                    .on_click(on_no),
            )
            .child(
                yes.kind(Kind::Primary)
                    .icon(Icon::Check)
                    .render(palette)
                    .debug_selector(|| "guess-yes".to_owned())
                    .on_click(on_yes),
            ),
    )
}

/// "Read as" and a chip a part: settled, suggested, to pick, or unknown.
fn reading_row(
    this: &WeakEntity<Assistant>,
    asking: &Asking,
    (key, may_doubt): (usize, bool),
    palette: &Palette,
) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(S1))
        .child(
            div()
                .caption()
                .text_color(rgb(palette.muted))
                .mr(px(2.))
                .child("Read as"),
        )
        .children(asking.reading.parts.iter().enumerate().map(|(at, part)| {
            let assumed = may_doubt && matches!(part.outcome, Outcome::Assumed { .. });
            let doubt = assumed.then(|| (WeakEntity::clone(this), at));
            stagger(
                at,
                chip(part, (key + at, doubt), palette),
                ("ask-chip", key + at),
            )
        }))
}

/// A part's chip; an assumption the person may doubt is pressed to change.
fn chip(
    part: &Part,
    (id, doubt): (usize, Option<(WeakEntity<Assistant>, usize)>),
    palette: &Palette,
) -> Div {
    let (fill, ink, mark, words, tipped): (u32, u32, &str, SharedString, SharedString) =
        match &part.outcome {
            Outcome::One(m) => (
                palette.added,
                palette.work_text,
                "",
                m.chip.to_string().into(),
                m.tip.to_string().into(),
            ),
            Outcome::Assumed { meaning: m, .. } => (
                palette.chip,
                palette.work_text,
                "~",
                m.chip.to_string().into(),
                m.tip.to_string().into(),
            ),
            Outcome::Suggested(m) => (
                palette.chip,
                palette.chip_text,
                "",
                m.chip.to_string().into(),
                m.tip.to_string().into(),
            ),
            Outcome::Several(found) => (
                palette.pending,
                palette.work_text,
                "?",
                format!("{} ×{}", part.words, found.len()).into(),
                format!(
                    "“{}” could mean {} things: pick one below",
                    part.words,
                    found.len()
                )
                .into(),
            ),
            Outcome::Missing => (
                palette.removed,
                palette.work_text,
                "×",
                part.words.to_string().into(),
                format!(
                    "“{}” isn't a name, a fact, a term or a kept value here",
                    part.words
                )
                .into(),
            ),
        };
    div().child(
        div()
            .id(("ask-chip-tip", id))
            .h(px(22.))
            .px(px(S2))
            .flex()
            .items_center()
            .gap(px(S1))
            .rounded(px(11.))
            .bg(rgb(fill))
            .text_color(rgb(ink))
            .small()
            .medium()
            .map(|d| match doubt {
                Some((this, at)) => d
                    .cursor_pointer()
                    .border_1()
                    .border_dashed()
                    .border_color(rgb(palette.strong))
                    .on_click(move |_, _, cx| {
                        this.update(cx, |assistant, cx| assistant.doubt(at, cx))
                            .ok();
                    }),
                None => d.cursor_default(),
            })
            .tooltip(tip(tipped, None))
            .child(div().max_w(px(220.)).truncate().child(words))
            .map(|d| {
                if mark.is_empty() {
                    d.when(matches!(part.outcome, Outcome::One(_)), |d| {
                        d.child(icon(Icon::Check, ICON_SMALL - 2., palette.ok))
                    })
                } else {
                    d.child(div().text_color(rgb(palette.muted)).child(mark))
                }
            }),
    )
}

/// One line: steps, tokens, and Details, which opens each step.
fn trail(
    this: &WeakEntity<Assistant>,
    (index, asking): (usize, &Asking),
    again: Option<Div>,
    palette: &Palette,
) -> Div {
    let steps = asking.trail.len();
    let tokens = crate::units::compact(asking.tokens());
    let said = match asking.phase {
        Phase::Choosing => format!("Waiting for you · {tokens} tokens"),
        Phase::Missing => "Stopped: a word wasn't found".to_owned(),
        _ => format!(
            "{steps} step{} · {tokens} tokens",
            if steps == 1 { "" } else { "s" }
        ),
    };
    let this = WeakEntity::clone(this);
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .id(("ask-trail", index))
                        .flex()
                        .items_center()
                        .gap(px(S1))
                        .caption()
                        .tabular()
                        .text_color(rgb(palette.muted))
                        .cursor_pointer()
                        .hover(|d| d.text_color(rgb(palette.work_text)))
                        .child(said)
                        .child("·")
                        .child(if asking.trail_open { "Hide" } else { "Details" })
                        .on_click(move |_, _, cx| {
                            this.update(cx, |assistant, cx| assistant.toggle_trail(index, cx))
                                .ok();
                        }),
                )
                // Retry and the versions, on the line that says how it went.
                .children(again),
        )
        .when(asking.trail_open, |d| {
            d.child(enter(
                ("ask-trail-open", index),
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .pl(px(S2))
                    .border_l_2()
                    .border_color(rgb(palette.border))
                    .children(asking.trail.iter().map(|step| {
                        div()
                            .flex()
                            .gap(px(S2))
                            .caption()
                            .tabular()
                            .text_color(rgb(palette.muted))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(step.what.to_string()),
                            )
                            .child(div().flex_none().child(if step.tokens > 0 {
                                format!(
                                    "{} ms · {} tokens",
                                    step.ms,
                                    crate::units::compact(step.tokens)
                                )
                            } else {
                                format!("{} ms", step.ms)
                            }))
                    })),
            ))
        })
}

/// What it is doing now, its words breathing while it works.
fn working_line(phase: Phase, key: usize, palette: &Palette) -> impl IntoElement {
    let words = super::waiting(phase).unwrap_or("Working…");
    div()
        .flex()
        .items_center()
        .gap(px(S1 + 2.))
        .small()
        .child(icon(Icon::Sparkle, ICON_SMALL, palette.accent))
        .child(crate::shell::assistant::view::shimmer(
            ("ask-working", key),
            words,
            palette,
        ))
}

/// The parts with several readings, each a row of short choices.
fn choices(this: &WeakEntity<Assistant>, asking: &Asking, palette: &Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(S3))
        .p(px(S3))
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.work))
        .children(
            asking
                .reading
                .parts
                .iter()
                .enumerate()
                .filter_map(|(at, part)| {
                    let Outcome::Several(meanings) = &part.outcome else {
                        return None;
                    };
                    let question = match part.role {
                        Role::Time => format!("Which “{}”?", part.words),
                        _ => format!("Which {}?", part.words),
                    };
                    Some(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(S1 + 2.))
                            .child(div().semibold().child(question))
                            .child(div().flex().flex_wrap().gap(px(S1)).children(
                                meanings.iter().enumerate().map(|(pick, meaning)| {
                                    let this = WeakEntity::clone(this);
                                    let chosen =
                                        asking.year_open && meaning.source == Source::YearStart;
                                    Button::new(
                                        ("ask-pick", at * 10 + pick),
                                        meaning.chip.to_string(),
                                    )
                                    .kind(if chosen {
                                        Kind::Primary
                                    } else {
                                        Kind::Secondary
                                    })
                                    .small()
                                    .render(palette)
                                    .on_click(
                                        move |_, _, cx| {
                                            this.update(cx, |assistant, cx| {
                                                assistant.pick(at, pick, cx);
                                            })
                                            .ok();
                                        },
                                    )
                                }),
                            ))
                            .when(asking.year_open && part.role == Role::Time, |d| {
                                d.child(months(this, palette))
                            })
                            .when(asking.doubted.contains(&at), |d| {
                                let this = WeakEntity::clone(this);
                                d.child(
                                    Button::new(("ask-else", at), "Something else…")
                                        .small()
                                        .render(palette)
                                        .on_click(move |_, _, cx| {
                                            this.update(cx, |assistant, cx| {
                                                assistant.unsure(at, cx);
                                            })
                                            .ok();
                                        }),
                                )
                            }),
                    )
                }),
        )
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

/// A word that matched nothing: said plainly, nothing guessed.
fn missing(
    this: &WeakEntity<Assistant>,
    assistant: &Assistant,
    asking: &Asking,
    palette: &Palette,
) -> Div {
    let Some((at, part)) = asking
        .reading
        .parts
        .iter()
        .enumerate()
        .find(|(_, p)| p.outcome == Outcome::Missing)
    else {
        return div();
    };
    let leave = WeakEntity::clone(this);
    div()
        .flex()
        .flex_col()
        .gap(px(S2))
        .p(px(S3))
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.work))
        .child(div().child(if asking.doubted.contains(&at) {
            format!("What does “{}” mean here?", part.words)
        } else {
            format!(
                "I couldn't find “{}” in this database, so I haven't guessed.",
                part.words
            )
        }))
        .children(
            assistant
                .meaning
                .as_ref()
                .map(|meaning| meaning.field.clone()),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(S2))
                .caption()
                .text_color(rgb(palette.muted))
                .child(div().flex_1().child("↵ asks again with it"))
                .child(
                    Button::new("ask-leave", "Ask without it")
                        .kind(Kind::Quiet)
                        .small()
                        .render(palette)
                        .on_click(move |_, _, cx| {
                            leave
                                .update(cx, |assistant, cx| assistant.leave_out(at, cx))
                                .ok();
                        }),
                ),
        )
}

/// "Run this on staging?": the query's first lines and the ways on.
fn permit(
    this: &WeakEntity<Assistant>,
    assistant: &Assistant,
    index: usize,
    asking: &Asking,
    palette: &Palette,
    newest: bool,
) -> Div {
    let Some(sql) = asking.sql.as_deref() else {
        return div();
    };
    let session = assistant.session.as_ref().filter(|_| newest);
    let on = session.map_or("", |s| &*s.on);
    let may_run = session.is_some_and(super::Session::runs);
    let title = if !newest || on.is_empty() {
        "The query".to_owned()
    } else if may_run {
        format!("Run this on {on}?")
    } else {
        format!("Open this on {on}?")
    };
    let checked = if asking.fixed > 0 {
        format!("Checked · fixed {} before you saw it", asking.fixed)
    } else {
        "Checked".to_owned()
    };
    card(palette)
        .child(
            div()
                .px(px(S3))
                .h(px(34.))
                .flex()
                .items_center()
                .gap(px(S2))
                .border_b_1()
                .border_color(rgb(palette.border))
                .child(div().flex_1().min_w_0().truncate().semibold().child(title))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .px(px(S1 + 2.))
                        .h(px(18.))
                        .rounded(px(9.))
                        .bg(rgb(palette.added))
                        .caption()
                        .child(icon(Icon::Check, ICON_SMALL, palette.ok))
                        .child(checked),
                ),
        )
        .child(sql_lines(
            this,
            index,
            sql,
            (asking.sql_open, assistant.dialect()),
            palette,
        ))
        .child(permit_actions(
            this,
            index,
            asking,
            palette,
            (newest, may_run, on),
        ))
}

/// A card's frame: a rounded box on the work colour.
fn card(palette: &Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.work))
        .overflow_hidden()
}

/// The query's first lines, each kept on one line, and Show all.
fn sql_lines(
    this: &WeakEntity<Assistant>,
    index: usize,
    sql: &str,
    (open, dialect): (bool, sequelizer_sql::Dialect),
    palette: &Palette,
) -> Div {
    let lines = sql.lines().count();
    let shown = if open { lines } else { lines.min(SQL_LINES) };
    let more = WeakEntity::clone(this);
    div()
        .px(px(S3))
        .py(px(S2))
        .small()
        .bg(rgb(palette.input))
        .child(
            div()
                .id(("ask-sql-lines", index))
                .overflow_x_scroll()
                .children(crate::sql_text::lines(sql, dialect, shown, palette)),
        )
        .when(lines > SQL_LINES, |d| {
            d.child(
                div()
                    .id(("ask-sql-more", index))
                    .mt(px(S1))
                    .caption()
                    .text_color(rgb(palette.accent))
                    .cursor_pointer()
                    .child(if open {
                        "Show less".to_owned()
                    } else {
                        format!("Show all {lines} lines")
                    })
                    .on_click(move |_, _, cx| {
                        more.update(cx, |assistant, cx| assistant.toggle_sql(index, cx))
                            .ok();
                    }),
            )
        })
}

/// Run, Open in a query tab and Copy; at suggest only, Open leads.
fn permit_actions(
    this: &WeakEntity<Assistant>,
    index: usize,
    asking: &Asking,
    palette: &Palette,
    (newest, may_run, on): (bool, bool, &str),
) -> Div {
    let running = asking.phase == Phase::Running;
    let (run, open, copy) = (
        WeakEntity::clone(this),
        WeakEntity::clone(this),
        WeakEntity::clone(this),
    );
    div()
        .px(px(S3))
        .py(px(S2))
        .flex()
        .items_center()
        .gap(px(S1))
        .when(newest && may_run, |row| {
            row.child(
                Button::new(
                    ("ask-run", index),
                    if running { "Running…" } else { "Run  ⌘↵" },
                )
                .kind(Kind::Primary)
                .small()
                .disabled(running)
                .render(palette)
                .on_click(move |_, _, cx| {
                    run.update(cx, Assistant::run_asked).ok();
                }),
            )
        })
        .child(
            Button::new(("ask-open", index), "Open in Query")
                .icon(Icon::Code)
                .kind(if newest && may_run {
                    Kind::Secondary
                } else {
                    Kind::Primary
                })
                .small()
                .render(palette)
                .on_click(move |_, _, cx| {
                    open.update(cx, |assistant, cx| assistant.open_asked(index, cx))
                        .ok();
                }),
        )
        .child(
            Button::new(("ask-copy", index), "Copy")
                .kind(Kind::Quiet)
                .small()
                .render(palette)
                .on_click(move |_, _, cx| {
                    if let Some(assistant) = copy.upgrade() {
                        assistant.read(cx).copy_asked(index, false, cx);
                    }
                }),
        )
        .when(newest && !may_run && !on.is_empty(), |row| {
            row.child(
                div()
                    .flex_1()
                    .text_right()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child("Suggest only here: you run it"),
            )
        })
}

/// What the turn at `index` answers: its question, or, where it only
/// says something is so, the question before it, answered again.
pub(in crate::shell::assistant) fn asked(turns: &[Turn], index: usize) -> &str {
    turns
        .get(..=index)
        .unwrap_or_default()
        .iter()
        .rev()
        .find(|turn| turn.told.is_none() && turn.against.is_none())
        .or_else(|| turns.get(index))
        .map_or("", |turn| &*turn.question)
}

/// An answer's name: what was measured by what, else the question.
pub(in crate::shell::assistant) fn title_of(ran: Option<&Ran>, question: &str) -> String {
    let by = |measure: &str, label: &str| {
        let words = format!("{measure} by {label}").replace('_', " ");
        let mut letters = words.chars();
        letters.next().map_or_else(String::new, |first| {
            first.to_uppercase().chain(letters).collect()
        })
    };
    match ran.map(|ran| &ran.shape) {
        Some(Shape::Bars { label, measure, .. }) => by(measure, label),
        Some(Shape::Series { time, measure, .. }) => by(measure, time),
        Some(Shape::Figures(_) | Shape::Rows) | None => question
            .lines()
            .next()
            .unwrap_or_default()
            .trim_end_matches(['?', '.', ' '])
            .to_owned(),
    }
}

/// An answer's mark: how its rows are drawn, or a query's.
pub(in crate::shell::assistant) const fn mark_of(ran: Option<&Ran>) -> Icon {
    match ran {
        None => Icon::Code,
        Some(ran) => match ran.shape {
            Shape::Rows => Icon::Table,
            Shape::Figures(_) | Shape::Bars { .. } | Shape::Series { .. } => Icon::Bars,
        },
    }
}

/// The answer as a live preview: its name, turned between its drawing,
/// its rows and its query, over the ways on.
fn answer_card(
    this: &WeakEntity<Assistant>,
    (index, question): (usize, &str),
    (asking, ran): (&Asking, &Ran),
    dialect: sequelizer_sql::Dialect,
    palette: &Palette,
) -> Div {
    let (faces, shown) = asking.faces(ran);
    let body = match shown {
        Face::Chart => div().children(shape::shape_view(index, ran, palette)),
        Face::Rows => div().children(rows_grid(ran, palette)),
        Face::Sql => sql_lines(
            this,
            index,
            asking.sql.as_deref().unwrap_or_default(),
            (asking.sql_open, dialect),
            palette,
        ),
    };
    card(palette)
        .child(
            div()
                .h(px(38.))
                .pl(px(S3))
                .pr(px(S1 + 2.))
                .flex()
                .items_center()
                .gap(px(S2))
                .child(icon(mark_of(Some(ran)), ICON, palette.muted))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .semibold()
                        .child(title_of(Some(ran), question)),
                )
                .child(face_switch(this, index, (faces, shown), palette)),
        )
        .child(body)
        .child(rows_foot(
            this,
            index,
            ran,
            asking.kept.as_ref().map(|(id, _)| *id),
            asking.board.as_ref(),
            palette,
        ))
}

/// Chart, Rows, SQL: the one shown raised on the track.
fn face_switch(
    this: &WeakEntity<Assistant>,
    index: usize,
    (faces, shown): (&'static [Face], Face),
    palette: &Palette,
) -> Div {
    div()
        .flex_none()
        .flex()
        .p(px(2.))
        .rounded(px(RADIUS))
        .bg(rgb(palette.input))
        .children(faces.iter().enumerate().map(|(at, &face)| {
            let this = WeakEntity::clone(this);
            let on = face == shown;
            let strong = palette.work_text;
            let name = match face {
                Face::Chart => "Chart",
                Face::Rows => "Rows",
                Face::Sql => "SQL",
            };
            div()
                .id(("ask-face", index * 10 + at))
                .debug_selector(move || format!("ask-face-{index}-{name}"))
                .h(px(22.))
                .px(px(S2 + 2.))
                .flex()
                .items_center()
                .rounded(px(RADIUS_SMALL))
                .small()
                .cursor_pointer()
                .when(on, |d| {
                    d.bg(rgb(palette.work)).shadow(button_shadow(palette))
                })
                .when(!on, |d| {
                    d.text_color(rgb(palette.muted))
                        .hover(move |s| s.text_color(rgb(strong)))
                })
                .child(name)
                .on_click(move |_, _, cx| {
                    this.update(cx, |assistant, cx| assistant.turn_card(index, face, cx))
                        .ok();
                })
        }))
}

/// The head and the first rows, numbers on the right.
fn rows_grid(ran: &Ran, palette: &Palette) -> Vec<Div> {
    let shown_columns = ran.columns.len().min(COLUMNS);
    let numeric: Vec<bool> = (0..shown_columns)
        .map(|c| {
            ran.rows.iter().take(ROWS).all(|row| {
                row.get(c)
                    .and_then(Option::as_deref)
                    .is_none_or(|v| v.parse::<f64>().is_ok())
            })
        })
        .collect();
    let right = |c: usize| numeric.get(c).copied().unwrap_or(false);
    let cell = |text: SharedString, right: bool, head: bool| {
        div()
            .flex_1()
            .min_w_0()
            .px(px(S2))
            .truncate()
            .when(right, Styled::text_right)
            .when(head, |d| d.medium().text_color(rgb(palette.muted)))
            .when(!head, |d| d.mono().tabular())
            .child(text)
    };
    let head = div()
        .h(px(26.))
        .flex()
        .items_center()
        .bg(rgb(palette.input))
        .border_b_1()
        .border_color(rgb(palette.border))
        .caption()
        .children(
            ran.columns
                .iter()
                .take(shown_columns)
                .enumerate()
                .map(|(c, name)| cell(name.to_string().into(), right(c), true)),
        );
    std::iter::once(head)
        .chain(ran.rows.iter().take(ROWS).enumerate().map(|(r, row)| {
            div()
                .h(px(24.))
                .flex()
                .items_center()
                .small()
                .when(r % 2 == 1, |d| d.bg(rgb(palette.stripe)))
                .children((0..shown_columns).map(|c| {
                    let value = row.get(c).and_then(Option::as_deref);
                    let text = value.map_or_else(
                        || SharedString::from("—"),
                        |v| short_number(v).to_owned().into(),
                    );
                    cell(text, right(c), false)
                }))
        }))
        .collect()
}

/// Puts the answer on a dashboard, or leads to the one it is on.
fn put_button(
    this: &WeakEntity<Assistant>,
    index: usize,
    board: Option<&(i64, SharedString)>,
    kept: Option<i64>,
    palette: &Palette,
) -> impl IntoElement {
    let put = WeakEntity::clone(this);
    let shown = board.map(|(id, _)| *id).zip(kept);
    let (label, mark) = board.map_or_else(
        || (SharedString::from("Add to dashboard"), Icon::Overview),
        |(_, name)| (format!("On {name}").into(), Icon::Check),
    );
    Button::new(("ask-put", index), label)
        .icon(mark)
        .small()
        .render(palette)
        .debug_selector(move || format!("ask-put-{index}"))
        .on_click(move |_, _, cx| {
            put.update(cx, |assistant, cx| {
                let turn = assistant.turns.get(index).map(|turn| turn.id);
                if let Some(event) = shown
                    .map(|(id, question)| AssistantEvent::Dashboard(id, question))
                    .or_else(|| turn.map(AssistantEvent::Put))
                {
                    cx.emit(event);
                }
            })
            // The window closed meanwhile.
            .ok();
        })
}

/// How many rows and how long, and the ways on.
fn rows_foot(
    this: &WeakEntity<Assistant>,
    index: usize,
    ran: &Ran,
    kept: Option<i64>,
    board: Option<&(i64, SharedString)>,
    palette: &Palette,
) -> Div {
    let said = match (ran.rows.len(), ran.more) {
        (0, _) => "No rows".to_owned(),
        (1, false) => "1 row".to_owned(),
        (n, false) => format!("{n} rows"),
        (n, true) => format!("First {n} rows"),
    };
    let wider = if ran.columns.len() > COLUMNS {
        format!(" · {} more columns in Query", ran.columns.len() - COLUMNS)
    } else {
        String::new()
    };
    let withheld = if ran.withheld.is_empty() {
        String::new()
    } else {
        format!(" · withheld {}", ran.withheld.join(", "))
    };
    let (open, copy, keep) = (
        WeakEntity::clone(this),
        WeakEntity::clone(this),
        WeakEntity::clone(this),
    );
    div()
        .px(px(S2))
        .h(px(40.))
        .flex()
        .items_center()
        .gap(px(S1))
        .border_t_1()
        .border_color(rgb(palette.line))
        .child(
            Button::new(("ask-rows-open", index), "Open in Query")
                .icon(Icon::Code)
                .small()
                .render(palette)
                .on_click(move |_, _, cx| {
                    open.update(cx, |assistant, cx| assistant.open_asked(index, cx))
                        .ok();
                }),
        )
        .child(
            save_button(("ask-keep", index), kept)
                .small()
                .render(palette)
                .debug_selector(move || format!("ask-keep-{index}"))
                .on_click(move |_, _, cx| {
                    keep.update(cx, |assistant, cx| {
                        let turn = assistant.turns.get(index).map(|turn| turn.id);
                        if let Some(event) = kept
                            .map(AssistantEvent::Question)
                            .or_else(|| turn.map(AssistantEvent::Keep))
                        {
                            cx.emit(event);
                        }
                    })
                    .ok();
                }),
        )
        .child(put_button(this, index, board, kept, palette))
        .child(
            Button::new(("ask-rows-copy", index), "Copy")
                .kind(Kind::Quiet)
                .icon(Icon::Copy)
                .small()
                .render(palette)
                .on_click(move |_, _, cx| {
                    if let Some(assistant) = copy.upgrade() {
                        assistant.read(cx).copy_asked(index, true, cx);
                    }
                }),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_right()
                .caption()
                .tabular()
                .text_color(rgb(palette.muted))
                .child(format!("{said} · {} ms{wider}{withheld}", ran.ms)),
        )
}

/// What the composer's words mean here, as they are typed: a row of
/// small chips over the composer, nothing sent.
pub(in crate::shell::assistant) fn glimpses(
    assistant: &Assistant,
    palette: &Palette,
) -> Option<Div> {
    if assistant.glimpses.is_empty() {
        return None;
    }
    Some(
        div()
            .flex()
            .items_center()
            .gap(px(S1))
            .overflow_hidden()
            .caption()
            .child(
                div()
                    .flex_none()
                    .text_color(rgb(palette.muted))
                    .child("Known here"),
            )
            .children(assistant.glimpses.iter().enumerate().map(|(at, glimpse)| {
                let words: SharedString = glimpse.words.to_string().into();
                stagger(
                    0,
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(3.))
                        .h(px(18.))
                        .px(px(S1 + 2.))
                        .rounded(px(RADIUS_SMALL))
                        .bg(rgb(if glimpse.sure {
                            palette.added
                        } else {
                            palette.pending
                        }))
                        .child(
                            div()
                                .text_color(rgb(palette.work_text))
                                .child(words.clone()),
                        )
                        .child(
                            div()
                                .text_color(rgb(palette.muted))
                                .child(format!("→ {}", glimpse.means)),
                        ),
                    SharedString::from(format!("glimpse-{at}-{words}")),
                )
            })),
    )
}

/// A decimal without the zeros that end it: the same value, shorter.
fn short_number(value: &str) -> &str {
    if value.contains('.') && value.parse::<f64>().is_ok() && !value.contains(['e', 'E']) {
        value.trim_end_matches('0').trim_end_matches('.')
    } else {
        value
    }
}

#[cfg(test)]
mod tests {
    use super::{Shape, short_number, title_of};
    use crate::shell::assistant::ask::{Asking, Face, Ran};

    fn ran(shape: Shape) -> Ran {
        Ran {
            columns: Box::default(),
            rows: Vec::new(),
            more: false,
            withheld: Box::default(),
            ms: 1,
            shape,
            before: None,
        }
    }

    #[test]
    fn an_answer_is_named_by_what_it_measures_or_by_its_question() {
        let bars = ran(Shape::Bars {
            label: "refund_reason".into(),
            measure: "refunds".into(),
            items: Vec::new(),
        });
        assert_eq!(title_of(Some(&bars), "Why?"), "Refunds by refund reason");
        let rows = ran(Shape::Rows);
        assert_eq!(
            title_of(Some(&rows), "Which orders?\nToday"),
            "Which orders"
        );
        assert_eq!(title_of(None, "Late orders."), "Late orders");
    }

    #[test]
    fn a_card_opens_on_its_drawing_and_stays_where_it_was_turned() {
        let figures = ran(Shape::Figures(Vec::new()));
        let mut asking = Asking::new();
        assert_eq!(asking.faces(&figures).1, Face::Chart);
        asking.face = Some(Face::Sql);
        assert_eq!(asking.faces(&figures).1, Face::Sql);
        // Rows with no shape have no drawing to turn to.
        asking.face = Some(Face::Chart);
        let (faces, shown) = asking.faces(&ran(Shape::Rows));
        assert_eq!((faces.len(), shown), (2, Face::Rows));
    }

    #[test]
    fn decimals_lose_only_their_ending_zeros() {
        assert_eq!(short_number("16315.5600000000"), "16315.56");
        assert_eq!(short_number("12.000"), "12");
        assert_eq!(short_number("1200"), "1200");
        assert_eq!(short_number("v1.0"), "v1.0");
        assert_eq!(short_number("1.0e10"), "1.0e10");
    }
}
