//! Changes to check: what the AI would change of the lines there are,
//! each as it is and as it would be, kept or left one at a time or all
//! together. In place of the page until closed; a table's own are on its
//! Meaning tab too, drawn alike.

use std::collections::BTreeSet;
use std::sync::Arc;

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, ElementId, IntoElement, ParentElement, SharedString,
    Styled, WeakEntity, Window, div, prelude::*, px, rgb,
};
use sequelizer_context::Name;

use super::page::card;
use super::past::{ABOUT, column_of, place_words, worded};
use super::waiting::{self, Left, Waiting, Which};
use super::{Meaning, MeaningEvent};
use crate::shell::uses::{Sort, Uses};
use crate::theme::Palette;
use crate::theme::size::{CARD_ROW, PAGE, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, tip};
use crate::units;

/// Lines drawn at first, and more at each press.
const LINES: usize = 60;
/// What reads the lines that would change, named under them at most.
const READING: usize = 6;

/// The page, while open.
pub(super) struct Reviewing {
    shown: usize,
}

/// What the last press came to.
pub(super) struct Done {
    about: Which,
    said: SharedString,
    /// What was left as it was, to put back.
    left: Vec<Left>,
}

fn of(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

impl Meaning {
    /// How many lines wait for a person; none while AI is off, as they
    /// are the AI's.
    pub(in crate::shell) fn waits(&self, cx: &App) -> usize {
        let known = self.known.as_ref().filter(|_| self.ai_on(cx));
        known.map_or(0, super::Known::waits)
    }

    pub(in crate::shell) fn open_review(&mut self, cx: &mut Context<Self>) {
        self.reviewing = Some(Reviewing { shown: LINES });
        self.settled = None;
        cx.notify();
    }

    fn close_review(&mut self, cx: &mut Context<Self>) {
        self.reviewing = None;
        self.settled = None;
        cx.notify();
    }

    /// Keeps the changes `which` says, or leaves the lines as they are.
    fn settle(&self, which: Which, keep: bool, cx: &Context<Self>) {
        let catalog = self.known.as_ref().and_then(|k| k.catalog.as_ref());
        let Some(catalog) = catalog.map(Arc::clone) else {
            return;
        };
        // The page's own copy: the store's job owns the other.
        let about = which.clone();
        self.keep(
            move |store, place| waiting::settle(store, place, &catalog, &which, keep),
            move |meaning, settled, cx| {
                // Pressed twice: the first did it.
                if settled.lines == 0 {
                    return;
                }
                let lines = units::count(of(settled.lines), "line", "lines");
                meaning.settled = Some(Done {
                    about,
                    said: if keep {
                        format!("{lines} changed. History has the way back.").into()
                    } else {
                        left_words(settled.lines).into()
                    },
                    left: settled.left,
                });
                meaning.changed(cx);
            },
            cx,
        );
    }

    /// Puts what was just left back to wait.
    fn wait_again(&mut self, cx: &mut Context<Self>) {
        let Some(done) = self.settled.take() else {
            return;
        };
        self.keep(
            move |store, place| waiting::wait_again(store, place.scope(), done.left),
            |meaning, (), cx| meaning.changed(cx),
            cx,
        );
        cx.notify();
    }

    /// "7 changes to check", on the database's page.
    pub(super) fn review_band(&self, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let waits = self.waits(cx);
        (waits > 0).then(|| {
            card(palette).bg(rgb(palette.dock)).child(
                div()
                    .pl(px(S4))
                    .pr(px(S2))
                    .py(px(S2))
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .body()
                                    .semibold()
                                    .child(format!("{} to check", changes(waits))),
                            )
                            .child(div().small().text_color(rgb(palette.muted)).child(UNTIL)),
                    )
                    .child(
                        Button::new("meaning-review", "Check them")
                            .kind(Kind::Primary)
                            .render(palette)
                            .debug_selector(|| "meaning-review".to_owned())
                            .on_click(cx.listener(|view, _, _, cx| view.open_review(cx))),
                    ),
            )
        })
    }

    pub(super) fn review_page(
        &self,
        reviewing: &Reviewing,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let waits = self.waits(cx);
        let waiting = self.known.as_ref().map_or(&[][..], |k| &k.waiting);
        let mut shown = 0;
        let groups: Vec<Div> = waiting
            .iter()
            .take_while(|_| waits > 0)
            .take_while(|text| {
                let more = shown < reviewing.shown;
                shown += if more { text.lines.len() } else { 0 };
                more
            })
            .enumerate()
            .map(|(at, text)| group(&cx.weak_entity(), (at, text), self.uses.read(cx), palette))
            .collect();
        div()
            .id("meaning-reviewing")
            .size_full()
            .overflow_y_scroll()
            .px(px(PAGE))
            .py(px(S4))
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(self.review_head(waits, palette, cx))
            .children(groups)
            .when(shown < waits, |d| {
                d.child(
                    div().child(
                        Button::new(
                            "meaning-review-more",
                            format!("Show more: {} left", changes(waits - shown)),
                        )
                        .kind(Kind::Quiet)
                        .render(palette)
                        .on_click(cx.listener(|view, _, _, cx| {
                            if let Some(reviewing) = &mut view.reviewing {
                                reviewing.shown += LINES;
                                cx.notify();
                            }
                        })),
                    ),
                )
            })
            .into_any_element()
    }

    /// What waits in all, what the last press came to, and all of it at
    /// once.
    fn review_head(&self, waits: usize, palette: &Palette, cx: &Context<Self>) -> Div {
        let said = match (&self.settled, waits) {
            (Some(done), _) => done.said.clone(),
            (None, 0) => "Nothing is left to check.".into(),
            (None, _) => format!("What the AI would change. {UNTIL}").into(),
        };
        let undo = self
            .settled
            .as_ref()
            .is_some_and(|done| !done.left.is_empty());

        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(S2))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().heading().child(match waits {
                        0 => "Changes to check".to_owned(),
                        n => format!("{} to check", changes(n)),
                    }))
                    // What a press came to takes this line's place:
                    // nothing moves.
                    .child(
                        div()
                            .body()
                            .truncate()
                            .text_color(rgb(palette.muted))
                            .child(said),
                    ),
            )
            .when(undo, |d| {
                d.child(
                    Button::new("meaning-wait-again", "Undo")
                        .kind(Kind::Quiet)
                        .render(palette)
                        .debug_selector(|| "meaning-wait-again".to_owned())
                        .on_click(cx.listener(|view, _, _, cx| view.wait_again(cx))),
                )
            })
            .when(waits > 1, |d| {
                d.child(
                    Button::new("meaning-leave-all", "Leave all")
                        .kind(Kind::Quiet)
                        .render(palette)
                        .debug_selector(|| "meaning-leave-all".to_owned())
                        .tooltip(tip(LEAVES, None))
                        .on_click(press(&cx.weak_entity(), Which::All, false)),
                )
                .child(
                    Button::new("meaning-keep-all", format!("Keep all {waits}"))
                        .kind(Kind::Primary)
                        .render(palette)
                        .debug_selector(|| "meaning-keep-all".to_owned())
                        .on_click(press(&cx.weak_entity(), Which::All, true)),
                )
            })
            .child(
                Button::new("meaning-review-close", "Done")
                    .render(palette)
                    .debug_selector(|| "meaning-review-close".to_owned())
                    .on_click(cx.listener(|view, _, _, cx| view.close_review(cx))),
            )
    }

    /// What waits for `name` alone, for its Meaning tab; or, once left,
    /// that it was, with Undo.
    pub(super) fn review_of(
        &self,
        name: &Name,
        this: &WeakEntity<Self>,
        palette: &Palette,
        cx: &App,
    ) -> Option<Div> {
        if !self.ai_on(cx) {
            return None;
        }
        let known = self.known.as_ref()?;
        let waiting = known
            .waiting
            .iter()
            .find(|text| text.about.as_ref() == Some(name));
        let left = self
            .settled
            .as_ref()
            .filter(|done| !done.left.is_empty())
            .filter(|done| match &done.about {
                Which::All => false,
                Which::Text(about) | Which::Line(about, _) => about.as_ref() == Some(name),
            });
        if waiting.is_none() && left.is_none() {
            return None;
        }
        // The press's own handle.
        let again = this.clone();
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .gap(px(S2))
                .children(waiting.map(|text| group(this, (0, text), self.uses.read(cx), palette)))
                .children(left.map(|done| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(S2))
                        .small()
                        .text_color(rgb(palette.muted))
                        // A cheap reference to the words.
                        .child(done.said.clone())
                        .child(
                            Button::new("meaning-wait-again", "Undo")
                                .kind(Kind::Quiet)
                                .render(palette)
                                .debug_selector(|| "meaning-wait-again".to_owned())
                                .on_click(move |_, _, cx| {
                                    again.update(cx, Self::wait_again).ok();
                                }),
                        )
                })),
        )
    }
}

const UNTIL: &str = "Answers go on using the lines there are until you keep a change.";
const LEAVES: &str = "Keeps the lines as they are, as yours";

fn left_words(lines: usize) -> String {
    match lines {
        1 => "Left as it was. The AI won't offer to change that line again.".to_owned(),
        n => format!("{n} lines left as they were. The AI won't offer to change them again."),
    }
}

fn changes(n: usize) -> String {
    units::count(of(n), "change", "changes")
}

/// Keeps or leaves `which` when pressed.
fn press(
    this: &WeakEntity<Meaning>,
    which: Which,
    keep: bool,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let this = WeakEntity::clone(this);
    move |_, _, cx| {
        // The store's job owns what it settles.
        this.update(cx, |meaning, cx| meaning.settle(which.clone(), keep, cx))
            .ok();
    }
}

/// Leave and Keep, side by side.
fn both(
    this: &WeakEntity<Meaning>,
    which: Which,
    (leave, keep): (ElementId, ElementId),
    (all, first): (Option<usize>, bool),
    palette: &Palette,
) -> Div {
    let (no, yes) = match all {
        Some(n) => ("Leave them".to_owned(), format!("Keep all {n}")),
        None => ("Leave".to_owned(), "Keep".to_owned()),
    };
    let selector = move |what: &'static str| {
        let whole = if all.is_some() { "-group" } else { "" };
        move || {
            if first {
                format!("meaning-{what}{whole}-first")
            } else {
                format!("meaning-{what}{whole}")
            }
        }
    };
    div()
        .flex_none()
        .flex()
        .gap(px(S1))
        .child(
            Button::new(leave, no)
                .kind(Kind::Quiet)
                .render(palette)
                .debug_selector(selector("leave"))
                .tooltip(tip(LEAVES, None))
                // Each button's own copy.
                .on_click(press(this, which.clone(), false)),
        )
        .child(
            Button::new(keep, yes)
                .render(palette)
                .debug_selector(selector("keep"))
                .on_click(press(this, which, true)),
        )
}

/// What waits for one text: each line as it is and as it would be, and
/// what is kept that reads them.
fn group(
    this: &WeakEntity<Meaning>,
    (at, text): (usize, &Waiting),
    uses: &Uses,
    palette: &Palette,
) -> Div {
    let about = &text.about;
    let ids = |what: &str| ElementId::from(SharedString::from(format!("meaning-{what}-{at}")));
    let title = div()
        .id(ids("review-about"))
        // The database is said in words, a table or a schema by its name.
        .map(|d| match about {
            Some(_) => d.mono(),
            None => d.body().semibold(),
        })
        .truncate()
        .child(place_words(about.as_ref()));
    // A table's leads to it.
    let title = match about.as_ref().filter(|name| !name.table.is_empty()) {
        Some(name) => {
            // The press's own copies.
            let (this, name) = (WeakEntity::clone(this), name.clone());
            title
                .cursor_pointer()
                .hover(|d| d.text_color(rgb(palette.accent)))
                .on_click(move |_, _, cx| {
                    this.update(cx, |_, cx| cx.emit(MeaningEvent::Open(name.clone())))
                        .ok();
                })
        }
        None => title,
    };
    let several = (text.lines.len() > 1).then_some(text.lines.len());
    let rows = text.lines.iter().enumerate().map(|(nth, line)| {
        // Each press owns which line it is about.
        let which = Which::Line(about.clone(), line.key.clone());
        let id = |what: &str| ids(&format!("{what}-{nth}"));
        div()
            .pl(px(S4))
            .pr(px(S2))
            .py(px(S2))
            .flex()
            .items_center()
            .gap(px(S3))
            .border_t_1()
            .border_color(rgb(palette.line))
            .child(
                div()
                    .w(px(ABOUT))
                    .flex_none()
                    .body()
                    .truncate()
                    .child(line.label.clone()),
            )
            .child(worded(line, palette))
            .child(both(
                this,
                which,
                (id("leave"), id("keep")),
                (None, at == 0 && nth == 0),
                palette,
            ))
    });
    card(palette)
        .child(
            div()
                .min_h(px(CARD_ROW + S3))
                .pl(px(S4))
                .pr(px(S2))
                .flex()
                .items_center()
                .gap(px(S3))
                .child(title)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .small()
                        .text_color(rgb(palette.muted))
                        .child(format!("{}. From: {}", changes(text.lines.len()), text.why)),
                )
                .children(several.map(|n| {
                    both(
                        this,
                        // The presses' own copy.
                        Which::Text(about.clone()),
                        (ids("leave-group"), ids("keep-group")),
                        (Some(n), at == 0),
                        palette,
                    )
                })),
        )
        .children(rows)
        .children(readers(this, (at, text), uses, palette))
}

/// The questions and dashboards that read the columns that would change.
fn readers(
    this: &WeakEntity<Meaning>,
    (at, text): (usize, &Waiting),
    uses: &Uses,
    palette: &Palette,
) -> Option<Div> {
    let name = text.about.as_ref().filter(|name| !name.table.is_empty())?;
    let lines: BTreeSet<(&Name, Option<&str>)> = text
        .lines
        .iter()
        .map(|line| (name, column_of(&line.key)))
        .collect();
    let reading = uses.reading(&lines);
    if reading.is_empty() {
        return None;
    }
    let more = reading.len().saturating_sub(READING);
    let each = reading.into_iter().take(READING).enumerate();
    Some(
        div()
            .pl(px(S4))
            .pr(px(S2))
            .py(px(S1))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(S1))
            .border_t_1()
            .border_color(rgb(palette.line))
            .bg(rgb(palette.page))
            .small()
            .text_color(rgb(palette.muted))
            .child(div().pr(px(S2)).child("These read what would change"))
            .children(each.map(|(nth, kept)| {
                let what = kept.what;
                let this = WeakEntity::clone(this);
                let id = SharedString::from(format!("meaning-reads-{at}-{nth}"));
                Button::new(ElementId::from(id), kept.name.clone())
                    .icon(Sort::of(what).icon())
                    .kind(Kind::Quiet)
                    .render(palette)
                    .on_click(move |_, _, cx| {
                        this.update(cx, |_, cx| cx.emit(MeaningEvent::OpenKept(what)))
                            .ok();
                    })
            }))
            .when(more > 0, |d| d.child(format!("and {more} more"))),
    )
}
