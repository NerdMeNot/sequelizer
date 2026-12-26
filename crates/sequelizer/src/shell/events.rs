//! Marking what happened on a day ("prices went up"), for every chart of
//! time of this database: the sheet over the window, with those marked
//! already under it. The marks themselves are `charts/events.rs`.

use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, ParentElement, Render,
    SharedString, Styled, Subscription, Window, WindowId, div, prelude::*, px, rgb,
};
use sequelizer_context::ask::Day;
use sequelizer_context::ask::period::Stretch;
use sequelizer_store::Event;

use super::Shell;
use super::flat::list_row;
use super::questions::Close;
use super::questions::look::labelled;
use crate::charts::events::{self, MarkEvent, Marked};
use crate::field::{FieldEvent, TextField};
use crate::theme::size::{RADIUS_LARGE, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, popover_shadow};
use crate::units::today;

/// How wide the sheet is, and the most its list takes.
const WIDTH: f32 = 380.;
const LISTED: f32 = 210.;
/// A day beside its words.
const WHEN: f32 = 120.;

pub(super) struct Closed;

pub(super) struct EventSheet {
    focus: FocusHandle,
    window: WindowId,
    /// The one being changed; 0 for a new one.
    id: i64,
    words: Entity<TextField>,
    when: Entity<TextField>,
    /// Why it couldn't be kept.
    wrong: Option<SharedString>,
    _typed: [Subscription; 2],
}

impl EventEmitter<Closed> for EventSheet {}

impl Focusable for EventSheet {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.words.focus_handle(cx)
    }
}

/// The days `text` says: one alone is that day.
fn days(text: &str, today: Day) -> Option<(Day, Day)> {
    if let Some(day) = Day::said(text, today) {
        return Some((day, day));
    }
    let stretch = Stretch::said(text, today)?;
    let (from, until) = (stretch.from?, stretch.until?);
    Some((from, until.plus_days(-1)))
}

/// The days as they are typed.
fn typed(from: Day, last: Day) -> String {
    if from == last {
        from.iso()
    } else {
        format!("{from} to {last}")
    }
}

impl EventSheet {
    fn new(what: MarkEvent, window: &Window, cx: &mut Context<Self>) -> Self {
        let id = window.window_handle().window_id();
        let known = match what {
            MarkEvent::Change(event) => events::of(id, cx).iter().find(|e| e.id == event).cloned(),
            MarkEvent::On(_) => None,
        };
        let (from, last) = match (&known, what) {
            (Some(known), _) => (known.from, known.last),
            (None, MarkEvent::On(day)) => (day, day),
            (None, MarkEvent::Change(_)) => (today(), today()),
        };
        let said = known.as_ref().map_or("", |known| known.words.as_ref());
        let words = cx.new(|cx| TextField::new(said, cx).with_placeholder("Prices went up"));
        let when = cx.new(|cx| {
            TextField::new(&typed(from, last), cx)
                .with_placeholder("2026-10-04, or 2026-10-01 to 2026-10-05")
        });
        let hear = |field: &Entity<TextField>, cx: &mut Context<Self>| {
            cx.subscribe(field, |sheet, _, event: &FieldEvent, cx| {
                sheet.wrong = None;
                if let FieldEvent::Submit = event {
                    sheet.keep(cx);
                }
                cx.notify();
            })
        };
        Self {
            focus: cx.focus_handle(),
            window: id,
            id: known.map_or(0, |known| known.id),
            _typed: [hear(&words, cx), hear(&when, cx)],
            words,
            when,
            wrong: None,
        }
    }

    /// Changes `event` in place of the one typed.
    fn pick(&mut self, event: &Marked, cx: &mut Context<Self>) {
        self.id = event.id;
        self.wrong = None;
        self.words
            .update(cx, |field, cx| field.set_text(&event.words, cx));
        let days = typed(event.from, event.last);
        self.when.update(cx, |field, cx| field.set_text(&days, cx));
        cx.notify();
    }

    fn keep(&mut self, cx: &mut Context<Self>) {
        let words = self.words.read(cx).text().trim();
        if words.is_empty() {
            return;
        }
        let Some((from, last)) = days(self.when.read(cx).text(), today()) else {
            self.wrong = Some("Say a day, as 2026-10-04, or two with \u{201c}to\u{201d}.".into());
            cx.notify();
            return;
        };
        let event = Event {
            id: self.id,
            from: from.iso().into(),
            last: last.iso().into(),
            words: words.into(),
        };
        events::change(
            self.window,
            move |store, scope| store.keep_event(scope, &event),
            cx,
        );
        cx.emit(Closed);
    }

    fn forget(&self, cx: &mut Context<Self>) {
        let id = self.id;
        events::change(self.window, move |store, _| store.forget_event(id), cx);
        cx.emit(Closed);
    }

    /// Those marked already, the newest first.
    fn listed(&self, palette: &Palette, cx: &Context<Self>) -> Option<impl IntoElement> {
        let marked = events::of(self.window, cx);
        if marked.is_empty() {
            return None;
        }
        let rows = marked.iter().rev().map(|event| {
            let on = event.id == self.id;
            let own = event.clone(); // the row's, to be picked
            let id = event.id;
            list_row(palette)
                .id(("marked", id.unsigned_abs()))
                .debug_selector(move || format!("marked-{id}"))
                .cursor_pointer()
                .when(on, |d| d.bg(rgb(palette.chip)))
                .when(!on, |d| d.hover(|s| s.bg(rgb(palette.hover))))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(event.words.clone()), // a cheap shared string
                )
                .child(
                    div()
                        .max_w(px(WHEN))
                        .flex_none()
                        .truncate()
                        .small()
                        .text_color(rgb(palette.muted))
                        .child(event.when()),
                )
                .on_click(cx.listener(move |sheet, _, _, cx| sheet.pick(&own, cx)))
        });
        Some(
            div()
                .pt(px(S3))
                .border_t_1()
                .border_color(rgb(palette.line))
                .flex()
                .flex_col()
                .gap(px(S1))
                .child(
                    div()
                        .px(px(S2))
                        .small()
                        .text_color(rgb(palette.muted))
                        .child("Marked already"),
                )
                .child(
                    div()
                        .id("marked-events")
                        .max_h(px(LISTED))
                        .overflow_y_scroll()
                        .children(rows),
                ),
        )
    }
}

impl Render for EventSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let changing = self.id != 0;
        let empty = self.words.read(cx).text().trim().is_empty();
        div()
            .key_context("Questions")
            .track_focus(&self.focus)
            .debug_selector(|| "event-sheet".to_owned())
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(Closed)))
            .w(px(WIDTH))
            .p(px(S4))
            .flex()
            .flex_col()
            .gap(px(S3))
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.work))
            .text_color(rgb(palette.work_text))
            .shadow(popover_shadow(palette))
            .child(div().title().child(if changing {
                "Change the event"
            } else {
                "Mark an event"
            }))
            .child(
                div()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child("It is shown on every chart over time of this database."),
            )
            .child(labelled("What happened", &self.words))
            .child(labelled("When", &self.when))
            // A cheap shared string.
            .children(
                self.wrong
                    .clone()
                    .map(|wrong| div().small().text_color(rgb(palette.danger)).child(wrong)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(div().flex_1().children(changing.then(|| {
                        div().flex().child(
                            Button::new("event-forget", "Remove")
                                .kind(Kind::Quiet)
                                .render(palette)
                                .debug_selector(|| "event-forget".to_owned())
                                .on_click(cx.listener(|sheet, _, _, cx| sheet.forget(cx))),
                        )
                    })))
                    .child(
                        Button::new("event-cancel", "Cancel")
                            .kind(Kind::Quiet)
                            .render(palette)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
                    )
                    .child(
                        Button::new("event-keep", if changing { "Keep" } else { "Mark it" })
                            .kind(Kind::Primary)
                            .disabled(empty)
                            .render(palette)
                            .debug_selector(|| "event-keep".to_owned())
                            .on_click(cx.listener(|sheet, _, _, cx| sheet.keep(cx))),
                    ),
            )
            .children(self.listed(palette, cx))
    }
}

impl Shell {
    /// Opens the sheet an event is marked on.
    pub(super) fn mark_event(
        &mut self,
        what: MarkEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let back = window.focused(cx);
        let sheet = cx.new(|cx| EventSheet::new(what, window, cx));
        sheet.focus_handle(cx).focus(window, cx);
        let closed = cx.subscribe_in(&sheet, window, move |shell, _, _: &Closed, window, cx| {
            shell.marking = None;
            if let Some(back) = &back {
                back.focus(window, cx);
            }
            cx.notify();
        });
        self.marking = Some((sheet, closed));
        cx.notify();
    }

    pub(super) fn event_sheet(&self, palette: &Palette) -> Option<gpui::Div> {
        self.marking.as_ref().map(|(sheet, _)| {
            div()
                .absolute()
                .inset_0()
                .pt(px(96.))
                .flex()
                .justify_center()
                .items_start()
                .bg(gpui::rgba(palette.shadow))
                .occlude()
                // An entity handle is a cheap reference.
                .child(sheet.clone())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_days_are_read_as_typed() {
        let today = Day::new(2026, 12, 26).unwrap();
        let said = |text| days(text, today).map(|(from, last)| typed(from, last));
        assert_eq!(said("2026-10-04").as_deref(), Some("2026-10-04"));
        assert_eq!(said("yesterday").as_deref(), Some("2026-12-25"));
        assert_eq!(
            said("2026-10-01 to 2026-10-05").as_deref(),
            Some("2026-10-01 to 2026-10-05")
        );
        assert_eq!(said("2026-11").as_deref(), Some("2026-11-01 to 2026-11-30"));
        assert_eq!(said("before 2020-01-01"), None);
        assert_eq!(said("soon"), None);
    }
}
