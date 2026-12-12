//! Asking the newest question again: Retry asks it as it was, Edit asks
//! it in other words. Each answer is kept as a version of the turn, and
//! the person moves between them with ‹ 2 / 3 ›. The conversation goes on
//! from the version shown, and the thread on disk keeps that version.

use gpui::{
    Context, Div, IntoElement, ParentElement, SharedString, Styled, WeakEntity, div, prelude::*,
    px, rgb,
};

use super::{Assistant, AssistantEvent, State, Turn};
use crate::assets::Icon;
use crate::local::Local;
use crate::theme::Palette;
use crate::theme::size::{ICON_SMALL, RADIUS, S1};
use crate::theme::ty::Type as _;
use crate::ui::{icon, tip};

/// A turn's other versions, and what ties it to the conversation and the
/// thread on disk.
#[derive(Debug, Clone, Default)]
pub(super) struct Again {
    /// Its question was put into the conversation sent to the model (a
    /// question read in phases isn't).
    pub(super) told: bool,
    /// Its row in the thread on disk, once kept.
    pub(super) kept_as: Option<i64>,
    /// The versions not shown, in the order they were asked.
    others: Vec<Turn>,
    /// Where the shown version sits among all of them.
    place: usize,
}

impl Again {
    /// How many versions there are, the shown one with them.
    pub(super) fn count(&self) -> usize {
        self.others.len() + 1
    }

    /// The shown version's place, from 0.
    pub(super) const fn place(&self) -> usize {
        self.place
    }
}

/// `shown` put back among `others` in its place, then `to` taken out as
/// the version to show: the rest, in order, become its others.
fn reorder(shown: Turn, mut others: Vec<Turn>, from: usize, to: usize) -> Option<Turn> {
    others.insert(from.min(others.len()), shown);
    if to >= others.len() {
        return None;
    }
    let mut next = others.remove(to);
    next.again.others = others;
    next.again.place = to;
    Some(next)
}

impl Assistant {
    /// Whether the newest question may be asked again now: nothing is
    /// being answered, and it was asked in this session.
    pub(super) fn may_retry(&self) -> bool {
        self.answering.is_none()
            && self.place.is_some()
            && self
                .turns
                .last()
                .is_some_and(|turn| !turn.earlier && !matches!(turn.state, State::Working(_)))
    }

    /// Asks the newest question again, as it was or in `words`: a new
    /// version of the turn, the earlier ones kept beside it.
    pub(super) fn retry(&mut self, words: Option<&str>, cx: &mut Context<Self>) {
        if !self.may_retry() {
            return;
        }
        let Some(mut old) = self.turns.pop() else {
            return;
        };
        if old.again.told
            && let Some(conversation) = &mut self.conversation
        {
            conversation.forget_last();
        }
        // Both versions keep their question: the new one owns its copy.
        let question: Box<str> = words.map_or_else(|| old.question.clone(), Box::from);
        self.asked += 1;
        let mut turn = Turn::new(self.asked, &question);
        turn.again.kept_as = old.again.kept_as;
        let mut others = std::mem::take(&mut old.again.others);
        // An attempt that failed or stopped before any answer isn't a
        // version worth going back to.
        if !old.answer.trim().is_empty() {
            others.insert(old.again.place.min(others.len()), old);
        }
        turn.again.place = others.len();
        turn.again.others = others;
        self.turns.push(turn);
        self.editing = None;
        self.start(&question, cx);
    }

    /// Shows the newest turn's version `to` (from 0): the conversation
    /// goes on from it, and the thread on disk keeps it.
    pub(super) fn show_version(&mut self, to: usize, cx: &mut Context<Self>) {
        if !self.may_retry() {
            return;
        }
        let Some(turn) = self.turns.last_mut() else {
            return;
        };
        if to == turn.again.place || to >= turn.again.count() {
            return;
        }
        let others = std::mem::take(&mut turn.again.others);
        let from = turn.again.place;
        let shown = std::mem::replace(turn, Turn::new(0, ""));
        let (told, kept_as) = (shown.again.told, shown.again.kept_as);
        let Some(mut next) = reorder(shown, others, from, to) else {
            return;
        };
        next.again.kept_as = kept_as;
        if let Some(conversation) = &mut self.conversation {
            if told {
                conversation.forget_last();
            }
            conversation.answered(&next.question, &next.answer);
            next.again.told = true;
        }
        *turn = next;
        self.keep_shown(cx);
        cx.notify();
    }

    /// Puts the newest question in the composer to be asked in other
    /// words; sending it asks it again.
    pub(super) fn edit(&mut self, cx: &mut Context<Self>) {
        if !self.may_retry() {
            return;
        }
        let Some(turn) = self.turns.last() else {
            return;
        };
        self.editing = Some(turn.id);
        // The composer and the thread tab's reply box each own their text.
        let question = turn.question.clone();
        self.composer
            .update(cx, |field, cx| field.set_text(&question, cx));
        cx.emit(AssistantEvent::Edit(question));
        cx.notify();
    }

    /// Leaves the question as it was.
    pub(super) fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        if self.editing.take().is_some() {
            self.composer.update(cx, |field, cx| field.set_text("", cx));
            cx.emit(AssistantEvent::Edit(Box::default()));
            cx.notify();
        }
    }

    /// The newest question being asked in other words, if it still is.
    pub fn editing(&self) -> bool {
        self.editing.is_some()
            && self.turns.last().map(|turn| turn.id) == self.editing
            && self.may_retry()
    }

    /// Writes the shown version over the turn kept on disk. Unwritten, the
    /// reopened thread shows the version written last; the screen is right
    /// either way.
    fn keep_shown(&self, cx: &Context<Self>) {
        let Some(turn) = self.turns.last() else {
            return;
        };
        let Some(id) = turn.again.kept_as else {
            return;
        };
        let kept = turn.kept();
        let writing = cx
            .global::<Local>()
            .ask(move |store| store.replace_thread_turn(id, &kept).ok());
        cx.spawn(async move |_, _| {
            writing.await;
        })
        .detach();
    }
}

impl Assistant {
    /// `SEQUELIZER_DEV_AGAIN=retry|edit|edit:<words>[,back]`: once the
    /// first answer is in, presses Retry, Edit, or asks it in `words`;
    /// `,back` then shows the first version once the second is in.
    pub(super) fn dev_again(&mut self, cx: &mut Context<Self>) {
        let Ok(how) = std::env::var("SEQUELIZER_DEV_AGAIN") else {
            return;
        };
        let (press, back) = how
            .strip_suffix(",back")
            .map_or((how.as_str(), false), |press| (press, true));
        let Some(turn) = self.turns.last() else {
            return;
        };
        match (turn.again.count(), turn.again.place()) {
            (1, _) => match press.split_once(':') {
                Some(("edit", words)) => self.retry(Some(words), cx),
                _ if press == "edit" => self.edit(cx),
                _ => self.retry(None, cx),
            },
            (2, 1) if back => self.show_version(0, cx),
            _ => {}
        }
    }
}

/// Under the newest answer: its versions (‹ 2 / 3 ›) and Retry.
pub(super) fn again_controls(
    this: &WeakEntity<Assistant>,
    turn: &Turn,
    palette: &Palette,
    may: bool,
    appearance: crate::theme::Appearance,
) -> Div {
    let (count, place) = (turn.again.count(), turn.again.place());
    // A failed answer says Try again in its own words.
    let retry = may && !matches!(turn.state, State::Failed { .. });
    div()
        .flex()
        .items_center()
        .gap(px(2.))
        .when(count > 1, |d| {
            d.child(step_button(
                this,
                ("version-back", turn.id),
                place.checked_sub(1),
                false,
                palette,
                may,
            ))
            .child(
                div()
                    .caption()
                    .tabular()
                    .text_color(rgb(palette.muted))
                    .child(format!("{} / {count}", place + 1)),
            )
            .child(step_button(
                this,
                ("version-on", turn.id),
                Some(place + 1).filter(|to| *to < count),
                true,
                palette,
                may,
            ))
        })
        .when(retry, |d| {
            d.child(retry_button(this, turn.id, palette, appearance))
        })
}

/// ‹ or ›: shows version `to`, greyed where there is none.
fn step_button(
    this: &WeakEntity<Assistant>,
    id: (&'static str, u64),
    to: Option<usize>,
    onward: bool,
    palette: &Palette,
    may: bool,
) -> impl IntoElement {
    let live = may && to.is_some();
    let hover = palette.hover_side;
    let this = WeakEntity::clone(this);
    let chevron = icon(
        Icon::ChevronLeft,
        ICON_SMALL,
        if live {
            palette.work_text
        } else {
            palette.strong
        },
    )
    .with_transformation(gpui::Transformation::rotate(gpui::radians(if onward {
        std::f32::consts::PI
    } else {
        0.
    })));
    div()
        .id(SharedString::from(format!("{}-{}", id.0, id.1)))
        .size(px(24.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(RADIUS))
        .when(live, |d| {
            d.cursor_pointer().hover(move |s| s.bg(rgb(hover)))
        })
        .child(chevron)
        .on_click(move |_, _, cx| {
            if let Some(to) = to.filter(|_| live) {
                this.update(cx, |assistant, cx| assistant.show_version(to, cx))
                    .ok();
            }
        })
}

fn retry_button(
    this: &WeakEntity<Assistant>,
    id: u64,
    palette: &Palette,
    appearance: crate::theme::Appearance,
) -> impl IntoElement {
    let hover = palette.hover_side;
    let this = WeakEntity::clone(this);
    div()
        .id(SharedString::from(format!("retry-{id}")))
        .size(px(24.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(RADIUS))
        .cursor_pointer()
        .hover(move |s| s.bg(rgb(hover)))
        .tooltip(tip("Ask again", None, appearance))
        .child(icon(Icon::Retry, ICON_SMALL, palette.muted))
        .on_click(move |_, _, cx| {
            this.update(cx, |assistant, cx| assistant.retry(None, cx))
                .ok();
        })
}

/// Beside the newest question, on hover: Edit, to ask it in other words.
pub(super) fn edit_button(
    this: &WeakEntity<Assistant>,
    id: u64,
    palette: &Palette,
    appearance: crate::theme::Appearance,
) -> impl IntoElement {
    let hover = palette.hover_side;
    let this = WeakEntity::clone(this);
    div()
        .id(SharedString::from(format!("edit-{id}")))
        .flex_none()
        .size(px(24.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(RADIUS))
        .cursor_pointer()
        .hover(move |s| s.bg(rgb(hover)))
        .tooltip(tip("Ask it another way", None, appearance))
        .child(icon(Icon::Edit, ICON_SMALL, palette.muted))
        .on_click(move |_, _, cx| {
            this.update(cx, Assistant::edit).ok();
        })
}

/// Over the composer while the newest question is asked another way.
pub(super) fn editing_line(this: &WeakEntity<Assistant>, palette: &Palette) -> Div {
    let this = WeakEntity::clone(this);
    let accent = palette.accent;
    div()
        .flex()
        .items_center()
        .gap(px(S1))
        .caption()
        .text_color(rgb(palette.muted))
        .child(icon(Icon::Edit, ICON_SMALL, palette.muted))
        .child(
            div()
                .flex_1()
                .child("Asking your last question another way"),
        )
        .child(
            div()
                .id("cancel-edit")
                .cursor_pointer()
                .text_color(rgb(accent))
                .child("Cancel")
                .on_click(move |_, _, cx| {
                    this.update(cx, Assistant::cancel_edit).ok();
                }),
        )
}

/// Over the question box once something was answered: what a follow-up
/// builds on, in one line, and a way to start afresh. Hidden while the
/// newest question is asked another way, or an answer is being written.
pub(super) fn continuing_line(
    assistant: &Assistant,
    this: &WeakEntity<Assistant>,
    palette: &Palette,
) -> Option<Div> {
    if assistant.editing() || assistant.answering.is_some() {
        return None;
    }
    let newest = assistant.turns.len().checked_sub(1)?;
    let (_, line) = assistant.carried(newest);
    let line = line?;
    let this = WeakEntity::clone(this);
    let hover = palette.hover_side;
    Some(
        div()
            .flex()
            .items_center()
            .gap(px(S1))
            .caption()
            .text_color(rgb(palette.muted))
            .child(div().flex_none().child("Continuing:"))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(palette.work_text))
                    .child(line),
            )
            .child(
                div()
                    .id("continuing-afresh")
                    .flex_none()
                    .size(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(RADIUS))
                    .cursor_pointer()
                    .hover(move |s| s.bg(rgb(hover)))
                    .tooltip(tip(
                        "Start a new conversation: the next question stands alone",
                        None,
                        assistant.appearance,
                    ))
                    .child(icon(Icon::Close, ICON_SMALL - 2., palette.muted))
                    .on_click(move |_, _, cx| {
                        this.update(cx, Assistant::forget).ok();
                    }),
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(question: &str) -> Turn {
        Turn::new(0, question)
    }

    fn order(shown: &Turn) -> Vec<&str> {
        let mut all: Vec<&str> = shown.again.others.iter().map(|t| &*t.question).collect();
        all.insert(shown.again.place, &shown.question);
        all
    }

    #[test]
    fn versions_keep_their_order_as_the_shown_one_moves() {
        let others = vec![turn("one"), turn("two")];
        let shown = reorder(turn("three"), others, 2, 0).unwrap();
        assert_eq!(&*shown.question, "one");
        assert_eq!(order(&shown), ["one", "two", "three"]);
        let mut shown = shown;
        let others = std::mem::take(&mut shown.again.others);
        let shown = reorder(shown, others, 0, 1).unwrap();
        assert_eq!(&*shown.question, "two");
        assert_eq!(order(&shown), ["one", "two", "three"]);
        assert!(reorder(turn("x"), Vec::new(), 0, 1).is_none());
    }
}
