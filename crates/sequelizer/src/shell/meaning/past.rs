//! History: every change to what is known about the database, a day at a
//! time, each with what it changed and Undo, and each earlier day to go
//! back to. In place of the page until closed.

use std::collections::BTreeSet;
use std::ops::Range;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    AnyElement, Context, Div, HighlightStyle, IntoElement, ParentElement, SharedString, Styled,
    StyledText, div, prelude::*, px, rgb,
};
use sequelizer_context::Name;
use sequelizer_context::history::{LineChange, Step};
use sequelizer_context::wording::differ;

use super::page::card;
use super::steps::{self, Steps, Undone};
use super::{Meaning, MeaningEvent};
use crate::shell::uses::Sort;
use crate::theme::Palette;
use crate::theme::size::{CARD_ROW, PAGE, S1, S2, S3, S4, TIGHT};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind};
use crate::units;

const DAY: i64 = 86_400;
/// The time, at a row's start.
const TIME: f32 = 72.;
/// What a changed line is about.
pub(super) const ABOUT: f32 = 260.;
/// Lines shown of what a step changed, and more at each press.
const LINES: usize = 40;
/// What reads a changed line, named under it at most.
const READING: usize = 6;

/// History, while open.
pub(super) struct Past {
    /// `None` until read.
    steps: Option<Steps>,
    /// The step whose lines are shown, by its first version, and how
    /// many of them.
    open: Option<(i64, usize)>,
    /// What the last press came to.
    said: Option<SharedString>,
    /// `SEQUELIZER_DEV_MEANING=history!`: the newest step's lines are
    /// shown once read.
    pub dev_unfold: bool,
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
            dev_unfold: false,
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
                    if std::mem::take(&mut past.dev_unfold) {
                        past.open = steps.steps.first().map(|step| (id_of(step), LINES));
                    }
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
            .px(px(PAGE))
            .py(px(S4))
            .flex()
            .flex_col()
            .gap(px(S3))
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
                            .child(div().heading().child("History"))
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
            .children(shown.and_then(|_| self.reading(step, palette, cx)))
    }

    /// The questions, dashboards and answers that read what a step
    /// changed; nothing where it only wrote what wasn't there.
    fn reading(&self, step: &Step, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let changed = step.parts.iter().filter_map(|part| {
            let about = part.about.as_ref().filter(|name| !name.table.is_empty())?;
            let lines = part.lines.iter().filter(|line| line.before.is_some());
            Some(lines.map(move |line| (about, column_of(&line.key))))
        });
        let changed: BTreeSet<(&Name, Option<&str>)> = changed.flatten().collect();
        let reading = self.uses.read(cx).reading(&changed);
        if reading.is_empty() {
            return None;
        }
        let more = reading.len().saturating_sub(READING);
        let each = reading.into_iter().take(READING).enumerate();
        Some(
            div()
                .debug_selector(|| "meaning-reading".to_owned())
                .px(px(S4))
                .py(px(S2))
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(S2))
                .border_t_1()
                .border_color(rgb(palette.line))
                .bg(rgb(palette.page))
                .small()
                .text_color(rgb(palette.muted))
                .child(
                    div()
                        .w(px(ABOUT + S1))
                        .flex_none()
                        .child("These read what changed"),
                )
                .children(each.map(|(at, kept)| {
                    let what = kept.what;
                    Button::new(("meaning-reading", at), kept.name.clone())
                        .icon(Sort::of(what).icon())
                        .kind(Kind::Quiet)
                        .render(palette)
                        .debug_selector(move || format!("meaning-reading-{at}"))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(MeaningEvent::OpenKept(what));
                        }))
                }))
                .when(more > 0, |d| d.child(format!("and {more} more"))),
        )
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
            .bg(rgb(palette.page))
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

/// The column a table's line is about; `None` for one of the whole
/// table.
pub(super) fn column_of(key: &str) -> Option<&str> {
    let (kind, rest) = key.split_once(':')?;
    match kind {
        "means" | "unit" | "currency" | "time" | "personal" | "avoid" => Some(rest),
        "code" | "join" => rest.split(':').next(),
        _ => None,
    }
}

/// An element's number for a version's.
fn index(id: i64) -> usize {
    usize::try_from(id).unwrap_or(0)
}

fn said(words: &'static str, palette: &Palette) -> Div {
    div().text_color(rgb(palette.muted)).child(words)
}

/// One changed line: what it is about, as it was, and as it is.
pub(super) fn change(about: Option<&Name>, line: &LineChange, palette: &Palette) -> Div {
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
                .child(div().mono().truncate().child(place_words(about)))
                .child(
                    div()
                        .caption()
                        .truncate()
                        .text_color(rgb(palette.muted))
                        .child(line.label.clone()),
                ),
        )
        .child(worded(line, palette))
}

/// What a text is about, as a person reads it.
pub(super) fn place_words(about: Option<&Name>) -> String {
    match about {
        None => "The database".to_owned(),
        Some(name) if name.table.is_empty() => name.schema.to_string(),
        Some(name) => name.to_string(),
    }
}

/// A line as it was over as it is, the words that differ marked.
pub(super) fn worded(line: &LineChange, palette: &Palette) -> Div {
    let (lost, gained) = match (&line.before, &line.after) {
        (Some(before), Some(after)) => differ(before, after),
        _ => (Vec::new(), Vec::new()),
    };
    let row = |sign: &'static str, ink: u32, said: AnyElement| {
        div()
            .flex()
            .gap(px(S2))
            .text_color(rgb(ink))
            .child(div().flex_none().w(px(S2)).mono().child(sign))
            .child(div().flex_1().min_w_0().child(said))
    };
    let marked = |text: &str, parts: Vec<Range<usize>>, tint: u32| {
        let style = HighlightStyle {
            background_color: Some(rgb(tint).into()),
            ..HighlightStyle::default()
        };
        StyledText::new(text.to_owned())
            .with_highlights(parts.into_iter().map(|part| (part, style)))
            .into_any_element()
    };
    let before = line.before.as_ref().map(|before| {
        let said = marked(before, lost, palette.removed);
        // Said over what it is now, or on its own when it goes.
        row("\u{2212}", palette.muted, said)
    });
    let after = match (&line.before, &line.after) {
        (None, Some(after)) => div().child(after.clone()),
        (Some(_), Some(after)) => row(
            "+",
            palette.title_text,
            marked(after, gained, palette.added),
        ),
        (_, None) => row(
            "",
            palette.muted,
            div().child("Taken away").into_any_element(),
        ),
    };
    div()
        .flex_1()
        .min_w_0()
        .body()
        .flex()
        .flex_col()
        .gap(px(TIGHT))
        .children(before)
        .child(after)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_of_its_column_or_of_the_whole_table() {
        assert_eq!(column_of("means:amount"), Some("amount"));
        assert_eq!(column_of("code:status:9"), Some("status"));
        assert_eq!(column_of("leave-out:status <> 9"), None);
        assert_eq!(column_of("row"), None);
    }
}
