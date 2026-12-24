//! History: every change to what is known about the database, a day at a
//! time, each with what it changed and Undo, and each earlier day to go
//! back to. In place of the page until closed.

use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    AnyElement, Context, Div, IntoElement, ParentElement, SharedString, Styled, div, prelude::*,
    px, rgb,
};
use sequelizer_context::Name;
use sequelizer_context::history::{LineChange, Step};

use super::Meaning;
use super::page::card;
use super::steps::{self, Steps, Undone};
use crate::theme::Palette;
use crate::theme::size::{CARD_ROW, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind};
use crate::units;

const DAY: i64 = 86_400;
/// The time, at a row's start.
const TIME: f32 = 72.;
/// What a changed line is about.
const ABOUT: f32 = 260.;
/// Lines shown of what a step changed, and more at each press.
const LINES: usize = 40;

/// History, while open.
pub(super) struct Past {
    /// `None` until read.
    steps: Option<Steps>,
    /// The step whose lines are shown, by its first version, and how
    /// many of them.
    open: Option<(i64, usize)>,
    /// What the last press came to.
    said: Option<SharedString>,
}

/// A step's name while the list is read again.
fn id_of(step: &Step) -> i64 {
    step.parts.first().map_or(0, |part| part.then)
}

fn secs(at: SystemTime) -> i64 {
    at.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

/// "22 Dec".
fn date(day: i64) -> String {
    let (_, month, date) = units::civil(day);
    format!("{date} {}", units::month_name(month))
}

/// What taking lines back came to.
pub(super) fn undone_words(undone: Undone) -> String {
    let of = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
    let did = match undone.lines {
        0 => "Nothing to undo".to_owned(),
        n => format!("{} put back", units::count(of(n), "line", "lines")),
    };
    match undone.left {
        0 => format!("{did}."),
        n => format!(
            "{did}. {} changed since, left as they are.",
            units::count(of(n), "line", "lines")
        ),
    }
}

impl Meaning {
    pub(in crate::shell) fn open_past(&mut self, cx: &mut Context<Self>) {
        self.past = Some(Past {
            steps: None,
            open: None,
            said: None,
        });
        self.load_past(cx);
        cx.notify();
    }

    pub(in crate::shell) fn close_past(&mut self, cx: &mut Context<Self>) {
        self.past = None;
        cx.notify();
    }

    /// Reads the steps again, if History is open.
    pub(super) fn load_past(&self, cx: &Context<Self>) {
        if self.past.is_none() {
            return;
        }
        self.keep(
            |store, place| steps::read(store, place.scope()),
            |meaning, steps, cx| {
                if let Some(past) = &mut meaning.past {
                    past.steps = Some(steps);
                    cx.notify();
                }
            },
            cx,
        );
    }

    /// Takes a step back.
    fn undo(&self, id: i64, cx: &Context<Self>) {
        let step = self
            .past
            .as_ref()
            .and_then(|past| past.steps.as_ref())
            .and_then(|read| read.steps.iter().find(|step| id_of(step) == id))
            // The store's job owns it.
            .cloned();
        if let Some(step) = step {
            self.put_back(move |store, scope| steps::undo(store, scope, &step), cx);
        }
    }

    fn go_back(&self, day: i64, offset: i64, cx: &Context<Self>) {
        self.put_back(
            move |store, scope| {
                steps::go_back(store, scope, steps::end_of(day, offset), &date(day))
            },
            cx,
        );
    }

    fn put_back(
        &self,
        job: impl FnOnce(
            &mut sequelizer_store::Store,
            sequelizer_store::Scope<'_>,
        ) -> Result<Undone, sequelizer_store::Error>
        + Send
        + 'static,
        cx: &Context<Self>,
    ) {
        self.keep(
            move |store, place| job(store, place.scope()),
            |meaning, undone, cx| {
                if let Some(past) = &mut meaning.past {
                    past.said = Some(undone_words(undone).into());
                }
                meaning.changed(cx);
            },
            cx,
        );
    }

    /// Shows what a step changed, or folds it away.
    fn unfold(&mut self, id: i64, cx: &mut Context<Self>) {
        if let Some(past) = &mut self.past {
            let shown = past.open.is_some_and(|(open, _)| open == id);
            past.open = (!shown).then_some((id, LINES));
            cx.notify();
        }
    }

    fn unfold_more(&mut self, cx: &mut Context<Self>) {
        if let Some((_, shown)) = self.past.as_mut().and_then(|past| past.open.as_mut()) {
            *shown += LINES;
            cx.notify();
        }
    }

    pub(super) fn past_page(
        &self,
        past: &Past,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let days = match &past.steps {
            None => vec![said("Reading its history…", palette)],
            Some(read) if read.steps.is_empty() => {
                vec![said("Nothing has been written yet.", palette)]
            }
            Some(read) => self.days(read, past, palette, cx),
        };
        div()
            .id("meaning-past")
            .size_full()
            .overflow_y_scroll()
            .px(px(20.))
            .py(px(S4))
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().headline().child("History"))
                            // What a press came to takes this line's place:
                            // nothing moves.
                            .child(
                                div()
                                    .body()
                                    .truncate()
                                    .text_color(rgb(palette.muted))
                                    .child(past.said.clone().unwrap_or_else(|| {
                                        format!(
                                        "Every change to what is known about {}. Going back is a \
                                         change too, so nothing is lost.",
                                        self.place.database
                                    )
                                    .into()
                                    })),
                            ),
                    )
                    .child(
                        Button::new("meaning-past-close", "Done")
                            .render(palette)
                            .debug_selector(|| "meaning-past-close".to_owned())
                            .on_click(cx.listener(|view, _, _, cx| view.close_past(cx))),
                    ),
            )
            .children(days)
            .into_any_element()
    }

    /// A card a day, newest first.
    fn days(&self, read: &Steps, past: &Past, palette: &Palette, cx: &Context<Self>) -> Vec<Div> {
        let today = (secs(SystemTime::now()) + read.offset).div_euclid(DAY);
        let day_of = |step: &Step| (secs(step.at) + read.offset).div_euclid(DAY);
        read.steps
            .chunk_by(|a, b| day_of(a) == day_of(b))
            .enumerate()
            .map(|(at, steps)| {
                let day = steps.first().map_or(today, day_of);
                let offset = read.offset;
                let first = steps.first().map_or(0, id_of);
                card(palette)
                    .child(
                        div()
                            .h(px(CARD_ROW + S1))
                            .pl(px(S4))
                            .pr(px(S2))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .body()
                                    .semibold()
                                    .child(units::day_heading(day, today)),
                            )
                            // The newest day is how it is now.
                            .when(at > 0, |d| {
                                d.child(
                                    Button::new(("meaning-back", index(first)), "Go back to here")
                                        .render(palette)
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            view.go_back(day, offset, cx);
                                        })),
                                )
                            }),
                    )
                    .children(
                        steps
                            .iter()
                            .map(|step| self.step(step, read.offset, past, palette, cx)),
                    )
            })
            .collect()
    }

    fn step(
        &self,
        step: &Step,
        offset: i64,
        past: &Past,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let id = id_of(step);
        let shown = past.open.filter(|(open, _)| *open == id).map(|(_, n)| n);
        let clock = (secs(step.at) + offset).rem_euclid(DAY);
        let (title, by) = steps::title(step);
        let look = match (shown, step.only_added() && step.by_ai) {
            (Some(_), _) => "Hide",
            (None, true) => "What it wrote",
            (None, false) => "What changed",
        };
        div()
            .border_t_1()
            .border_color(rgb(palette.line))
            .child(
                div()
                    .pl(px(S4))
                    .pr(px(S2))
                    .py(px(S2))
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(
                        div()
                            .w(px(TIME))
                            .flex_none()
                            .small()
                            .tabular()
                            .text_color(rgb(palette.muted))
                            .child(format!("{:02}:{:02}", clock / 3_600, (clock % 3_600) / 60)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().body().medium().truncate().child(title))
                            .child(div().small().text_color(rgb(palette.muted)).child(by)),
                    )
                    .child(
                        Button::new(("meaning-look", index(id)), look)
                            .kind(Kind::Quiet)
                            .render(palette)
                            .on_click(cx.listener(move |view, _, _, cx| view.unfold(id, cx))),
                    )
                    .child(self.undo_button(step, palette, cx)),
            )
            .children(shown.map(|shown| Self::lines(step, shown, palette, cx)))
    }

    /// Undo, or why there is nothing to undo.
    fn undo_button(&self, step: &Step, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let id = id_of(step);
        let words = match (step.live, step.lines()) {
            (0, _) => {
                return div()
                    .px(px(S3))
                    .small()
                    .text_color(rgb(palette.muted))
                    .child("No longer in use")
                    .into_any_element();
            }
            (1, _) => "Undo".to_owned(),
            (n, all) if n == all => format!("Undo all {n}"),
            (n, _) => format!("Undo {n}"),
        };
        let newest = self
            .past
            .as_ref()
            .and_then(|past| past.steps.as_ref()?.steps.first())
            .is_some_and(|first| id_of(first) == id);
        Button::new(("meaning-undo", index(id)), words)
            .render(palette)
            .when(newest, |b| {
                b.debug_selector(|| "meaning-undo-newest".to_owned())
            })
            .on_click(cx.listener(move |view, _, _, cx| view.undo(id, cx)))
            .into_any_element()
    }

    fn lines(step: &Step, shown: usize, palette: &Palette, cx: &Context<Self>) -> Div {
        let all = step.lines();
        let rows = step
            .parts
            .iter()
            .flat_map(|part| part.lines.iter().map(|line| (part.about.as_ref(), line)))
            .take(shown)
            .map(|(about, line)| change(about, line, palette));
        div()
            .bg(rgb(palette.code.current_line))
            .children(rows)
            .when(all > shown, |d| {
                let more = LINES.min(all - shown);
                d.child(
                    div().px(px(S2)).py(px(S1)).child(
                        Button::new("meaning-more", format!("Show {more} more of {all}"))
                            .kind(Kind::Quiet)
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| view.unfold_more(cx))),
                    ),
                )
            })
    }
}

/// An element's number for a version's.
fn index(id: i64) -> usize {
    usize::try_from(id).unwrap_or(0)
}

fn said(words: &'static str, palette: &Palette) -> Div {
    div().text_color(rgb(palette.muted)).child(words)
}

/// One changed line: what it is about, as it was struck through, and as
/// it is.
pub(super) fn change(about: Option<&Name>, line: &LineChange, palette: &Palette) -> Div {
    let place = match about {
        None => "The database".to_owned(),
        Some(name) if name.table.is_empty() => name.schema.to_string(),
        Some(name) => name.to_string(),
    };
    div()
        .px(px(S4))
        .py(px(S2))
        .flex()
        .gap(px(S3))
        .border_t_1()
        .border_color(rgb(palette.line))
        .child(
            div()
                .w(px(ABOUT))
                .flex_none()
                .overflow_hidden()
                .child(div().mono().truncate().child(place))
                .child(
                    div()
                        .caption()
                        .truncate()
                        .text_color(rgb(palette.muted))
                        .child(line.label.clone()),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .body()
                .children(line.before.as_ref().map(|before| {
                    div()
                        .line_through()
                        .text_color(rgb(palette.muted))
                        .child(before.clone())
                }))
                .child(match &line.after {
                    Some(after) => div().child(after.clone()),
                    None => div().text_color(rgb(palette.muted)).child("Removed"),
                }),
        )
}
