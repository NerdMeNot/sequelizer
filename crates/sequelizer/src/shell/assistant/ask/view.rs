//! How an answer read in phases draws: brief by design. What it did is one
//! line until opened, what it assumed a chip each, the answer a sentence
//! and a card. Each card comes in once, rising a
//! few pixels as it fades in, and nothing moves after.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, Context, Div, ElementId, IntoElement, ParentElement,
    SharedString, Styled, WeakEntity, div, ease_out_quint, prelude::*, px, rgb,
};
use sequelizer_context::ask::{self, Outcome};

mod card;
mod choose;
mod figures;
mod overview;

pub(in crate::shell::assistant) use card::{
    asked, beside, card, card_name, foot, head, mark_of, title_of, unix,
};

use super::{Asking, Guess, Nothing, Phase, Ran, Step, Tried, taken_as};
use crate::assets::Icon;
use crate::markdown;
use crate::shell::assistant::aged::aged;
use crate::shell::assistant::steps::{Line, in_all, line, opened, strip};
use crate::shell::assistant::{Assistant, settle, thinking};
use crate::theme::Palette;
use crate::theme::size::{HAIR, ICON_SMALL, RADIUS, RADIUS_SMALL, S1, S2, S3, TIGHT};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, icon, tip};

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

/// How strongly an answer's words are drawn once its card was changed.
const BEFORE: f32 = 0.55;

/// What the rows answer, in the model's words.
fn sentences(asking: &Asking, palette: &Palette) -> Option<Div> {
    // What to ask next is drawn under the card, once it is all there.
    let (said, _) = ask::split_next(&asking.summary);
    if !said.is_empty() {
        // Words that may yet say the query is wrong wait until that is known.
        let held = asking.working() && ask::may_be_wrong(&asking.summary);
        // The rows under them say something else since.
        let strength = if asking.moved_on { BEFORE } else { 1. };
        return (!held).then(|| markdown::view(said, 0, palette).opacity(strength));
    }
    // Changed on the card, what was said of it before stays, faint, so the
    // card isn't moved from under the press.
    let (before, _) = ask::split_next(asking.said_before()?);
    Some(markdown::view(before, 0, palette).opacity(BEFORE))
}

/// A turn read in phases: what was done, what
/// was found, what was assumed, then the card.
pub(in crate::shell::assistant) fn asking_view(
    this: &WeakEntity<Assistant>,
    assistant: &Assistant,
    index: usize,
    asking: &Asking,
    palette: &Palette,
    (newest, again): (bool, Option<Div>),
) -> Div {
    let key = index * 100;
    let thought = assistant
        .turns
        .get(index)
        .map_or("", |turn| &*turn.thinking);
    let shown = newest && !asking.working();
    let body = div()
        .flex()
        .flex_col()
        .gap(px(S3))
        .child(steps(
            this,
            (index, asking),
            (thought, assistant.elapsed(), assistant.with_stronger(index)),
            again,
            palette,
        ))
        .when(newest && asking.phase == Phase::Choosing, |d| {
            d.child(enter(
                ("ask-choose", key),
                choose::choices(this, assistant, asking, palette),
            ))
        })
        .when(newest && asking.phase == Phase::Missing, |d| {
            d.child(enter(
                ("ask-missing", key),
                missing(this, assistant, asking, palette),
            ))
        })
        .children(waiting_words(assistant, asking, newest))
        .children(sentences(asking, palette))
        .children(asking.note.as_ref().map(|note| {
            div()
                .small()
                .text_color(rgb(palette.muted))
                // Shown text is owned by the element.
                .child(note.to_string())
        }))
        .children(
            asking
                .nothing
                .as_ref()
                .map(|nothing| none(this, key, (nothing, newest), palette)),
        )
        .children(put_right(asking, palette))
        .children(remembered(this, key, (asking, newest), palette))
        .children(shown.then(|| guess(this, key, asking, palette)).flatten())
        .children(settle::lines(this, assistant, index, palette))
        .children(assumed(this, key, (asking, shown), palette));
    body.children(asking.overview.as_ref().map(|profiled| {
        enter(
            ("ask-overview", key),
            overview::overview_view(this, key, profiled, palette),
        )
    }))
    .when(asking.sql.is_some() && asking.ran.is_none(), |d| {
        d.child(enter(
            ("ask-permit", key),
            card::waiting(this, assistant, (index, asking), newest, palette),
        ))
    })
    .children(asking.ran.as_ref().map(|ran| {
        let card = rows_card(this, assistant, index, (asking, ran), palette);
        enter(("ask-rows", key), card)
    }))
    .children(
        asking
            .ran
            .as_ref()
            .filter(|ran| {
                shown
                    && asking.phase == Phase::Done
                    && ran.sent == 0
                    && !ran.listed.rows.is_empty()
                    && asking.summary.is_empty()
                    && asking.nothing.is_none()
                    && assistant.session.is_some()
            })
            .map(|ran| card::only_you(this, index, ran, palette)),
    )
    .when(shown && !asking.next.is_empty(), |d| {
        d.child(nexts(this, key, &asking.next, palette))
    })
    .children(asking.why.as_ref().map(|why| {
        let ways = newest && assistant.may_retry();
        stopped(this, index, (why, asking.tried.as_ref()), ways, palette)
    }))
}

/// The card of an answer's rows, and what was offered on it.
fn rows_card(
    this: &WeakEntity<Assistant>,
    assistant: &Assistant,
    index: usize,
    (asking, ran): (&Asking, &Ran),
    palette: &Palette,
) -> Div {
    let turn = assistant.turns.get(index).map(|turn| turn.id);
    let busy = assistant.is_reading_again();
    let age = turn.and_then(|turn| aged(this, (index, turn, asking), busy, palette));
    card::answer(
        this,
        (index, card_name(&assistant.turns, index), age),
        (asking, ran),
        (
            assistant.dialect(),
            assistant.about_at(index).map(|about| &about.from),
            assistant.can().is_none_or(|can| can.statement_stats),
            assistant.made_for().map(|(_, name)| name),
        ),
        palette,
    )
    .children(
        assistant
            .offered
            .as_ref()
            .filter(|open| turn == Some(open.turn))
            .map(|open| card::offered(this, open, palette)),
    )
}

/// Why it stopped, and the ways on: asked again, in other words, or the
/// query as far as it got, to be put right by hand.
fn stopped(
    this: &WeakEntity<Assistant>,
    index: usize,
    (why, tried): (&str, Option<&Tried>),
    ways: bool,
    palette: &Palette,
) -> Div {
    let (again, edit, open) = (
        WeakEntity::clone(this),
        WeakEntity::clone(this),
        WeakEntity::clone(this),
    );
    let line = div()
        .flex()
        .items_center()
        .gap(px(S2))
        .child(icon(Icon::Alert, ICON_SMALL, palette.warning))
        // Shown text is owned by the element.
        .child(div().flex_1().min_w_0().child(why.to_owned()));
    let said = tried.map(|tried| {
        div()
            .small()
            .text_color(rgb(palette.muted))
            .child(format!("The database said: {}", tried.said))
    });
    div()
        .flex()
        .flex_col()
        .gap(px(S2))
        .child(line)
        .children(said)
        .when(ways, |d| {
            d.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(S2))
                    .child(
                        Button::new(("ask-again", index), "Try again")
                            .icon(Icon::Retry)
                            .render(palette)
                            .debug_selector(|| "ask-again".to_owned())
                            .on_click(move |_, _, cx| {
                                // The window closed meanwhile.
                                again.update(cx, Assistant::try_again).ok();
                            }),
                    )
                    .child(
                        Button::new(("ask-reword", index), "Ask it another way")
                            .icon(Icon::Edit)
                            .render(palette)
                            .debug_selector(|| "ask-reword".to_owned())
                            .on_click(move |_, _, cx| {
                                // The window closed meanwhile.
                                edit.update(cx, Assistant::edit).ok();
                            }),
                    )
                    .when(tried.is_some(), |d| {
                        d.child(
                            Button::new(("ask-tried", index), "Fix it in Query")
                                .icon(Icon::Code)
                                .render(palette)
                                .debug_selector(|| "ask-tried".to_owned())
                                .on_click(move |_, _, cx| {
                                    open.update(cx, |assistant, cx| {
                                        assistant.open_asked(index, cx);
                                    })
                                    // The window closed meanwhile.
                                    .ok();
                                }),
                        )
                    }),
            )
        })
}

/// Questions to ask next, each asked when pressed.
fn nexts(this: &WeakEntity<Assistant>, key: usize, next: &[Box<str>], palette: &Palette) -> Div {
    let ask = |(at, question): (usize, &str)| {
        let this = WeakEntity::clone(this);
        // Owned by the handler, which outlives this frame.
        let asked: SharedString = question.to_string().into();
        Button::new(("ask-next", key + at), asked.clone())
            .icon(Icon::ArrowUp)
            .small()
            .render(palette)
            .debug_selector(move || format!("ask-next-{at}"))
            .on_click(move |_, _, cx| {
                this.update(cx, |assistant, cx| assistant.ask(&asked, cx))
                    // The window closed meanwhile.
                    .ok();
            })
    };
    div()
        .flex()
        .flex_wrap()
        .gap(px(S2))
        .children(next.iter().map(|question| &**question).enumerate().map(ask))
}

/// Why nothing was found, what is there instead, and what to ask next.
fn none(
    this: &WeakEntity<Assistant>,
    key: usize,
    (nothing, newest): (&Nothing, bool),
    palette: &Palette,
) -> Div {
    let said = [Some(nothing.why.said()), nothing.why.beside()];
    let said: Vec<String> = said.into_iter().flatten().collect();
    let next = if newest { &*nothing.next } else { &[] };
    let other = WeakEntity::clone(this);
    let other = (newest && nothing.part.is_some()).then(|| {
        Button::new(("ask-mean-other", key), "I mean something else")
            .kind(Kind::Quiet)
            .small()
            .render(palette)
            .debug_selector(|| "ask-mean-other".into())
            .on_click(move |_, _, cx| {
                other
                    .update(cx, Assistant::mean_other)
                    // The window closed meanwhile.
                    .ok();
            })
    });
    div()
        .flex()
        .flex_col()
        .gap(px(S3))
        .child(markdown::view(&said.join(" "), 0, palette))
        .child(nexts(this, key, next, palette).children(other))
}

/// Over a query that waits: who runs it.
fn waiting_words(assistant: &Assistant, asking: &Asking, newest: bool) -> Option<Div> {
    let waits = newest && asking.phase == Phase::Ready && asking.ran.is_none();
    let session = assistant.session.as_ref().filter(|_| waits)?;
    Some(div().prose().child(if session.runs() {
        "Here is the query. It runs when you say so.".to_owned()
    } else {
        format!(
            "This would tell us. I don't run anything on {}.",
            session.on
        )
    }))
}

/// What the server refused at first, and that it was put right.
fn put_right(asking: &Asking, palette: &Palette) -> Option<Div> {
    let refused = asking.trail.iter().rev().find(|step| step.refused)?;
    let line = |mark, ink, said: String| {
        div()
            .flex()
            .items_center()
            .gap(px(S2))
            .child(icon(mark, ICON_SMALL, ink))
            .child(div().flex_1().min_w_0().truncate().child(said))
    };
    asking.sql.is_some().then(|| {
        div()
            .flex()
            .flex_col()
            .gap(px(S1))
            .small()
            .text_color(rgb(palette.muted))
            .child(line(
                Icon::Alert,
                palette.warning,
                format!("First try failed: {}", refused.what),
            ))
            .child(line(
                Icon::Check,
                palette.ok,
                "Put it right, and checked it again".to_owned(),
            ))
    })
}

/// What the person's last word on a meaning came to, and Undo.
fn remembered(
    this: &WeakEntity<Assistant>,
    key: usize,
    (asking, newest): (&Asking, bool),
    palette: &Palette,
) -> Option<Div> {
    let kept = asking.remembered.as_ref()?;
    let this = WeakEntity::clone(this);
    // A shared string: a cheap reference.
    Some(
        strip(Icon::Check, kept.said.clone(), palette).when(newest && kept.undo.is_some(), |d| {
            d.child(
                Button::new(("ask-undo", key), "Undo")
                    .kind(Kind::Quiet)
                    .render(palette)
                    .debug_selector(|| "ask-undo".to_owned())
                    .on_click(move |_, _, cx| {
                        // The window closed meanwhile.
                        this.update(cx, Assistant::undo_word).ok();
                    }),
            )
        }),
    )
}

/// A word whose meaning was guessed, said beside the answer, to agree with
/// or change: one line, one guess at a time.
fn guess(
    this: &WeakEntity<Assistant>,
    key: usize,
    asking: &Asking,
    palette: &Palette,
) -> Option<Div> {
    let (at, part, meaning) = asking.reading.guessed()?;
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

/// "Assumed", and each thing taken without being told, pressed to change.
/// The first guess is asked about on a line of its own.
fn assumed(
    this: &WeakEntity<Assistant>,
    key: usize,
    (asking, may_doubt): (&Asking, bool),
    palette: &Palette,
) -> Option<Div> {
    let asked = asking.reading.guessed().filter(|_| may_doubt);
    let asked = asked.map(|(at, ..)| at);
    let mut taken = asking
        .reading
        .parts
        .iter()
        .enumerate()
        .filter(|(at, part)| asked != Some(*at) && matches!(part.outcome, Outcome::Assumed { .. }))
        .peekable();
    taken.peek()?;
    let hover = palette.hover_side;
    Some(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(TIGHT))
            .small()
            .child(div().text_color(rgb(palette.muted)).child("Assumed"))
            .children(taken.filter_map(|(at, part)| {
                let meaning = part.meaning()?;
                let this = WeakEntity::clone(this);
                Some(
                    div()
                        .id(("ask-assumed", key + at))
                        .h(px(24.))
                        .max_w(px(280.))
                        .px(px(S2))
                        .flex()
                        .items_center()
                        .rounded(px(RADIUS))
                        .bg(rgb(palette.dock))
                        .text_color(rgb(palette.accent))
                        .tooltip(tip(meaning.tip.to_string(), None))
                        .child(div().truncate().child(meaning.chip.to_string()))
                        .when(may_doubt, |d| {
                            d.cursor_pointer()
                                .hover(move |d| d.bg(rgb(hover)))
                                .on_click(move |_, _, cx| {
                                    this.update(cx, |assistant, cx| assistant.doubt(at, cx))
                                        // The window closed meanwhile.
                                        .ok();
                                })
                        }),
                )
            })),
    )
}

/// What it did, behind one quiet line: what it does now while it works,
/// how long it took after, pressed for the steps and what was thought.
/// The question's versions stand beside it.
fn steps(
    this: &WeakEntity<Assistant>,
    (index, asking): (usize, &Asking),
    (thought, secs, with): (&str, Option<u64>, Option<&SharedString>),
    again: Option<Div>,
    palette: &Palette,
) -> Div {
    let now = super::waiting(asking.phase);
    let said = match (now, with) {
        (Some(now), _) => Line::Now(asking.handed().unwrap_or_else(|| now.into()), secs),
        (None, Some(with)) => Line::Worked(format!("{}, with {with}", asking.worked())),
        (None, None) => Line::Worked(asking.worked()),
    };
    let taken = |step: &Step| {
        div()
            .flex()
            .flex_col()
            .gap(px(TIGHT))
            .child(
                div()
                    .flex()
                    .gap(px(S3))
                    .when(step.refused, |d| d.text_color(rgb(palette.warning)))
                    .when(step.handed, |d| {
                        d.medium().text_color(rgb(palette.work_text))
                    })
                    .child(div().flex_1().min_w_0().child(step.what.to_string()))
                    .child(div().flex_none().child(thinking::took(step.ms, step.spend))),
            )
            .children(thinking::whole(&step.thought, palette))
    };
    let this = WeakEntity::clone(this);
    let receipt = thinking::receipt(asking.spend());
    let first = asking.by_each();
    div()
        .flex()
        .flex_col()
        .gap(px(TIGHT))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                // Kept from another day, its steps aren't.
                .child(div().when(now.is_some() || !asking.trail.is_empty(), |d| {
                    d.child(line(
                        ("ask-trail", index),
                        said,
                        asking.trail_open,
                        palette,
                        move |_, _, cx| {
                            this.update(cx, |assistant, cx| assistant.toggle_trail(index, cx))
                                // The window closed meanwhile.
                                .ok();
                        },
                    ))
                }))
                .children(again),
        )
        .when(asking.trail_open, |d| {
            d.child(enter(
                ("ask-trail-open", index),
                opened(palette)
                    .children(asking.trail.iter().map(taken))
                    .children(thinking::now(thought, palette).filter(|_| now.is_some()))
                    .when(now.is_none(), |d| {
                        d.child(in_all(index, &receipt, first.as_deref(), palette))
                    }),
            ))
        })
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
                        .gap(px(HAIR))
                        .h(px(18.))
                        .px(px(TIGHT))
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
