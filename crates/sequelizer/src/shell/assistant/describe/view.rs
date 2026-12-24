//! How a description and what a person said draw in a conversation: three
//! steps that are there from the start, so nothing moves as they pass, a
//! card of what came of it, and one quiet line for each thing kept or
//! guessed.

use gpui::{
    AnyElement, Div, IntoElement, ParentElement, SharedString, Styled, WeakEntity, div, prelude::*,
    px, rgb,
};

use super::{Against, Describing, Ended, Known, Told};
use crate::assets::Icon;
use crate::markdown;
use crate::shell::assistant::ask::view::enter;
use crate::shell::assistant::view::shimmer;
use crate::shell::assistant::{Assistant, AssistantEvent, State, Turn};
use crate::shell::meaning::{Finished, mine_label, says_otherwise};
use crate::theme::Palette;
use crate::theme::size::{ICON, ICON_SMALL, RADIUS_LARGE, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, icon};
use crate::units;

/// The room a step's mark takes.
const STEP: f32 = 16.;

fn many(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// The word for `n` of something, said apart from the figure.
const fn counted(n: usize, one: &'static str, more: &'static str) -> &'static str {
    if n == 1 { one } else { more }
}

/// Where a step is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum At {
    Waiting,
    Now,
    Done,
}

/// One quiet line on the accent's own ground: something kept, or guessed.
pub(in crate::shell::assistant) fn strip(mark: Icon, said: SharedString, palette: &Palette) -> Div {
    div()
        .min_h(px(44.))
        .pl(px(S3))
        .pr(px(S2))
        .py(px(S1 + 2.))
        .flex()
        .items_center()
        .gap(px(S2))
        .rounded(px(RADIUS_LARGE))
        .bg(rgb(palette.dock))
        .child(icon(mark, ICON_SMALL, palette.accent))
        .child(div().flex_1().min_w_0().child(said))
}

/// A turn that asked for a description.
pub(in crate::shell::assistant) fn described_view(
    this: &WeakEntity<Assistant>,
    turn: &Turn,
    described: &Describing,
    palette: &Palette,
) -> Div {
    let body = described.ended.as_ref().map(|ended| {
        enter(
            ("described", turn.id),
            card(this, turn.id, (described, ended), palette),
        )
    });
    div()
        .flex()
        .flex_col()
        .gap(px(S3))
        .children(steps(turn, described, palette))
        .children(body)
        // Entity handles are cheap references.
        .children(described.asking.clone())
}

fn steps(turn: &Turn, described: &Describing, palette: &Palette) -> Option<Div> {
    let stopped = matches!(turn.state, State::Stopped(_));
    let progress = match (&described.progress, &described.ended) {
        (_, Some(Ended::Database(done))) => Some(&done.progress),
        (progress, _) => progress.as_ref(),
    };
    let ended = described.ended.is_some();
    let name = &described.name;
    let on = &described.on;
    let Some(progress) = progress else {
        // A table, or a run about to start.
        let said = if ended {
            format!("Read {name} and wrote what it holds")
        } else {
            format!("Describing {name}…")
        };
        let at = if ended { At::Done } else { At::Now };
        return (!stopped).then(|| div().child(step(("describe-one", turn.id), at, said, palette)));
    };
    let tables = units::count(many(progress.tables), "table", "tables");
    let lines = units::count(many(progress.lines), "line", "lines");
    let wrote = if ended {
        if progress.values {
            format!("Wrote {lines} and checked them on {on}")
        } else {
            format!("Wrote {lines} from names and queries alone")
        }
    } else if progress.whole {
        format!("Wrote {lines}, now what they add up to…")
    } else {
        format!("Writing: {} of {tables}, {lines}", progress.done)
    };
    let queries = match progress.statements {
        Some(0) => "No queries of yours to learn from yet".to_owned(),
        Some(n) => format!("Read {} you ran", units::count(many(n), "query", "queries")),
        None => "Reading the queries you ran…".to_owned(),
    };
    let read = progress.statements.is_some();
    let now = |done: bool| match (done, stopped) {
        (true, _) => At::Done,
        (false, true) => At::Waiting,
        (false, false) => At::Now,
    };
    let last = if read { now(ended) } else { At::Waiting };
    Some(
        div()
            .flex()
            .flex_col()
            .gap(px(S1 + 2.))
            .child(step(
                ("describe-tables", turn.id),
                At::Done,
                format!("Read {tables}, their keys and comments"),
                palette,
            ))
            .child(step(
                ("describe-queries", turn.id),
                now(read),
                queries,
                palette,
            ))
            .child(step(("describe-lines", turn.id), last, wrote, palette)),
    )
}

fn step(id: (&'static str, u64), at: At, said: String, palette: &Palette) -> Div {
    let mark = div()
        .size(px(STEP))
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
            _ => d.border_1().border_color(rgb(palette.strong)),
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

fn card(
    this: &WeakEntity<Assistant>,
    turn: u64,
    (described, ended): (&Describing, &Ended),
    palette: &Palette,
) -> Div {
    let (said, figures, tokens, missed) = match ended {
        Ended::Database(done) => {
            let Finished { said, missed, .. } = &**done;
            let words = (done.words > 0).then(|| {
                (
                    done.words.to_string(),
                    counted(done.words, "word you use", "words you use"),
                )
            });
            let figures = [
                (
                    done.tables.to_string(),
                    counted(done.tables, "table", "tables"),
                ),
                (format!("{} of {}", done.columns, done.of), "columns"),
            ];
            (
                Some(said).filter(|said| !said.is_empty()),
                figures.into_iter().chain(words).collect::<Vec<_>>(),
                done.tokens,
                missed.clone(),
            )
        }
        Ended::Table {
            said,
            columns,
            tokens,
        } => (
            None,
            vec![(format!("{said} of {columns}"), "columns")],
            *tokens,
            None,
        ),
    };
    div()
        .rounded(px(RADIUS_LARGE))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.work))
        .child(
            div()
                .px(px(S4))
                .pt(px(S3))
                .pb(px(S3))
                .flex()
                .flex_col()
                .gap(px(S2))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(S2))
                        .child(icon(Icon::Sparkle, ICON, palette.muted))
                        .child(
                            div()
                                .semibold()
                                .child(format!("{}, described", described.name)),
                        ),
                )
                .children(said.map(|said| markdown::view(said, 0, palette)))
                .child(
                    div()
                        .flex()
                        .gap(px(S4 * 2.))
                        .children(figures.into_iter().map(|(figure, what)| {
                            div()
                                .child(div().headline().tabular().child(figure))
                                .child(div().small().text_color(rgb(palette.muted)).child(what))
                        })),
                )
                .children(
                    missed
                        .map(|missed| div().small().text_color(rgb(palette.danger)).child(missed)),
                ),
        )
        .child(foot(this, turn, (described, tokens), palette))
}

/// The card's foot: where what was written is, and what it cost.
fn foot(
    this: &WeakEntity<Assistant>,
    turn: u64,
    (described, tokens): (&Describing, u64),
    palette: &Palette,
) -> Div {
    let whole = matches!(described.ended, Some(Ended::Database(_)));
    let (open, place) = match &described.what {
        sequelizer_context::ask::Describe::Database => ("Open in Explorer", Known::Database),
        // The click's own copy.
        sequelizer_context::ask::Describe::Table(name) => {
            ("Open the table", Known::Table(name.clone()))
        }
    };
    div()
        .p(px(S2))
        .flex()
        .items_center()
        .gap(px(S2))
        .border_t_1()
        .border_color(rgb(palette.line))
        .child(go(
            this,
            ("described-open", turn),
            (open, Icon::Table),
            place,
            palette,
        ))
        .when(whole, |d| {
            d.child(go(
                this,
                ("described-changed", turn),
                ("What it changed", Icon::Scales),
                Known::History,
                palette,
            ))
        })
        .child(div().flex_1())
        .child(
            div()
                .pr(px(S1))
                .caption()
                .tabular()
                .text_color(rgb(palette.muted))
                .child(format!("{} tokens", units::grouped(tokens))),
        )
}

/// A button that leads to where a meaning is seen.
fn go(
    this: &WeakEntity<Assistant>,
    id: (&'static str, u64),
    (label, mark): (&'static str, Icon),
    place: Known,
    palette: &Palette,
) -> AnyElement {
    let this = WeakEntity::clone(this);
    Button::new(id, label)
        .icon(mark)
        .render(palette)
        .debug_selector(move || id.0.to_owned())
        .on_click(move |_, _, cx| {
            this.update(cx, |_, cx| cx.emit(AssistantEvent::Known(place.clone())))
                .ok();
        })
        .into_any_element()
}

/// What the person said that the rows speak against, with the figures:
/// left as it was, or kept all the same.
pub(in crate::shell::assistant) fn against_view(
    this: &WeakEntity<Assistant>,
    turn: u64,
    against: &Against,
    palette: &Palette,
) -> Div {
    if let Some(settled) = &against.settled {
        // Its own copy of a shared string.
        return strip(Icon::Check, settled.clone(), palette);
    }
    let (mine, leave) = (WeakEntity::clone(this), WeakEntity::clone(this));
    div()
        .p(px(S4))
        .flex()
        .flex_col()
        .gap(px(S3))
        .rounded(px(RADIUS_LARGE))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.work))
        .child(says_otherwise(&against.objections, palette))
        .child(
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap(px(S1))
                .child(
                    Button::new(("against-mine", turn), mine_label(against.alone.as_deref()))
                        .kind(Kind::Quiet)
                        .render(palette)
                        .debug_selector(|| "against-mine".to_owned())
                        .on_click(move |_, _, cx| {
                            mine.update(cx, |assistant, cx| assistant.keep_against(turn, cx))
                                .ok();
                        }),
                )
                .child(
                    Button::new(("against-leave", turn), "Leave it as it was")
                        .kind(Kind::Primary)
                        .render(palette)
                        .debug_selector(|| "against-leave".to_owned())
                        .on_click(move |_, _, cx| {
                            leave
                                .update(cx, |assistant, cx| assistant.leave_against(turn, cx))
                                .ok();
                        }),
                ),
        )
}

/// What the person said, kept: with Undo, and where it is.
pub(in crate::shell::assistant) fn told_view(
    this: &WeakEntity<Assistant>,
    turn: u64,
    told: &Told,
    palette: &Palette,
) -> Div {
    if let Some(undone) = &told.undone {
        // Its own copy of a shared string.
        return strip(Icon::Check, undone.clone(), palette);
    }
    let (undo, see) = (WeakEntity::clone(this), WeakEntity::clone(this));
    let place = told.place();
    strip(Icon::Check, told.words().into(), palette)
        .child(
            Button::new(("told-undo", turn), "Undo")
                .kind(Kind::Quiet)
                .render(palette)
                .debug_selector(|| "told-undo".to_owned())
                .on_click(move |_, _, cx| {
                    undo.update(cx, |assistant, cx| assistant.undo_told(turn, cx))
                        .ok();
                }),
        )
        .child(
            Button::new(("told-see", turn), "See it")
                .kind(Kind::Quiet)
                .render(palette)
                .debug_selector(|| "told-see".to_owned())
                .on_click(move |_, _, cx| {
                    see.update(cx, |_, cx| cx.emit(AssistantEvent::Known(place.clone())))
                        .ok();
                }),
        )
}
