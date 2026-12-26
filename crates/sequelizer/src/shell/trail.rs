//! Where the person has been in this window, to go back (⌘[) and forward
//! again (⌘]), as in a browser. No way of moving says so itself: what is in
//! front is looked at as the window is drawn, so none can be forgotten.

use gpui::{AnyElement, App, Context, IntoElement as _, SharedString, Window, prelude::*};
use sequelizer_engine::Surface;

use super::dashboards::errand::MadeFor;
use super::{GoBack, GoForward, Shell};
use crate::assets::Icon;
use crate::theme::Palette;
use crate::ui::{icon_button, tip};

/// The most places remembered.
const LONGEST: usize = 50;

/// Somewhere a person can be, by what keeps its name as things change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Place {
    /// A tab, by its number.
    Tab(u32),
    /// A conversation, by its thread once it has one.
    Converse(Option<i64>),
    /// A question, or the shelf of them.
    Question(Option<i64>),
    Dashboard(Option<i64>),
    /// One of the pages there is only one of.
    Page(Surface),
}

impl Place {
    /// Whether going from this to `next` is going anywhere: a conversation
    /// is given its thread, and a new dashboard its id, where they are.
    const fn becomes(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Converse(None), Self::Converse(_)) | (Self::Dashboard(None), Self::Dashboard(_))
        )
    }
}

#[derive(Debug, Default)]
pub(super) struct Trail {
    here: Option<Place>,
    back: Vec<Place>,
    ahead: Vec<Place>,
    /// The next move is a way back of its own ("Back to it"): it is
    /// followed as one, never added.
    returning: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    Back,
    Ahead,
}

impl Trail {
    /// The person is at `now`.
    fn note(&mut self, now: Place) {
        let returning = std::mem::take(&mut self.returning);
        let Some(was) = self.here.replace(now).filter(|was| *was != now) else {
            return;
        };
        if was.becomes(now) {
            return;
        }
        if returning && self.back.last() == Some(&now) {
            self.back.pop();
            self.ahead.push(was);
            return;
        }
        self.back.push(was);
        self.ahead.clear();
        let over = self.back.len().saturating_sub(LONGEST);
        self.back.drain(..over);
    }

    /// The dashboard left for the questions looked at since.
    fn dashboard_before(&self) -> Option<MadeFor> {
        let mut back = self.back.iter().rev();
        match back.find(|place| !matches!(place, Place::Question(_)))? {
            Place::Dashboard(id) => Some(MadeFor(*id)),
            _ => None,
        }
    }

    /// The nearest place `way` that is still there.
    fn next(&self, way: Way, is_there: impl Fn(Place) -> bool) -> Option<Place> {
        let places = match way {
            Way::Back => &self.back,
            Way::Ahead => &self.ahead,
        };
        let still = |place: &Place| Some(*place) != self.here && is_there(*place);
        places.iter().rev().copied().find(still)
    }

    /// Goes to the nearest place `way`, those that are gone forgotten.
    fn take(&mut self, way: Way, is_there: impl Fn(Place) -> bool) -> Option<Place> {
        let to = self.next(way, is_there)?;
        let (from, onto) = match way {
            Way::Back => (&mut self.back, &mut self.ahead),
            Way::Ahead => (&mut self.ahead, &mut self.back),
        };
        let at = from.iter().rposition(|place| *place == to)?;
        from.truncate(at);
        onto.extend(self.here.replace(to));
        Some(to)
    }
}

impl Shell {
    fn here(&self, cx: &App) -> Option<Place> {
        Some(match self.surface {
            Surface::Work => Place::Tab(self.active_tab()?.number),
            Surface::Converse => Place::Converse(self.assistant.read(cx).thread_shown()),
            Surface::Questions => Place::Question(self.questions.view.read(cx).shown()),
            Surface::Dashboards => Place::Dashboard(self.dashboards.view.read(cx).shown()),
            page => Place::Page(page),
        })
    }

    /// Remembers where the window is, as it is drawn.
    pub(super) fn note_place(&mut self, cx: &App) {
        if let Some(here) = self.here(cx) {
            self.trail.note(here);
        }
    }

    /// The move about to be made leads back: a bar's "Back to it".
    pub(super) const fn returning(&mut self) {
        self.trail.returning = true;
    }

    /// Whether going back leads to a conversation: a page one opened says so
    /// only then, not whenever it is seen again.
    pub(super) fn conversation_led_here(&self) -> bool {
        matches!(self.trail.back.last(), Some(Place::Converse(_)))
    }

    /// The dashboard gone from to where the person is among the questions.
    pub(super) fn dashboard_before(&self) -> Option<MadeFor> {
        self.trail.dashboard_before()
    }

    /// The same, for Optimise.
    pub(super) fn optimise_led_here(&self) -> bool {
        self.trail.back.last() == Some(&Place::Page(Surface::Optimise))
    }

    fn is_there(&self, place: Place, cx: &App) -> bool {
        match place {
            Place::Tab(number) => self.tab_index(number).is_some(),
            Place::Converse(_) => self.ai_on(cx),
            Place::Question(Some(id)) => {
                let all = self.questions.view.read(cx).all();
                all.iter().any(|q| q.id == id)
            }
            Place::Dashboard(Some(id)) => {
                let all = self.dashboards.view.read(cx).all();
                all.iter().any(|d| d.id == id)
            }
            Place::Question(None) | Place::Dashboard(None) | Place::Page(_) => true,
        }
    }

    /// ⌘[: out of what an answer was looked into, else to the place before.
    pub(super) fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.questions_shown() && self.questions.view.read(cx).is_looking_into() {
            self.returning();
            let view = &self.questions.view;
            view.update(cx, super::questions::Questions::back);
            return;
        }
        self.note_place(cx);
        let next = self.trail.next(Way::Back, |place| self.is_there(place, cx));
        let talked = !self.off_work() && self.active_tab().is_some_and(|t| t.came.is_some());
        if talked && matches!(next, Some(Place::Converse(_))) {
            // As the bar over it does.
            self.back_to_conversation(window, cx);
            return;
        }
        let from_optimise = !self.off_work() && self.active_tab().is_some_and(|t| t.from.is_some());
        if from_optimise && next == Some(Place::Page(Surface::Optimise)) {
            // Once the change is made, to where it is followed.
            self.back_to_optimise(window, cx);
            return;
        }
        self.go_along(Way::Back, window, cx);
    }

    /// ⌘]: where ⌘[ was pressed.
    pub(super) fn go_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.go_along(Way::Ahead, window, cx);
    }

    fn go_along(&mut self, way: Way, window: &mut Window, cx: &mut Context<Self>) {
        // Not drawn since the last move: where it led is remembered first.
        self.note_place(cx);
        let mut trail = std::mem::take(&mut self.trail);
        let to = trail.take(way, |place| self.is_there(place, cx));
        self.trail = trail;
        match to {
            None => {}
            Some(Place::Tab(number)) => self.show_tab_number(number, window, cx),
            Some(Place::Converse(Some(thread)))
                if self.assistant.read(cx).thread_shown() != Some(thread) =>
            {
                self.show_conversation(thread, window, cx);
            }
            Some(Place::Converse(_)) => self.open_converse(window, cx),
            Some(Place::Question(to)) => {
                self.open_questions(window, cx);
                self.questions
                    .view
                    .update(cx, |view, cx| view.go_to(to, cx));
            }
            Some(Place::Dashboard(to)) => {
                self.open_dashboards(window, cx);
                if let Some(id) = to {
                    self.dashboards
                        .view
                        .update(cx, |view, cx| view.show(id, cx));
                }
            }
            Some(Place::Page(Surface::Optimise)) => self.open_optimise(window, cx),
            Some(Place::Page(Surface::Lake)) => self.open_lake(window, cx),
            Some(Place::Page(_)) => self.open_monitor(window, cx),
        }
    }

    /// What `place` is called.
    fn called(&self, place: Place, cx: &App) -> SharedString {
        let named = |name: Option<&str>, else_: &'static str| {
            // Drawn words own their text.
            name.map_or_else(|| else_.into(), |name| SharedString::from(name.to_owned()))
        };
        match place {
            Place::Tab(number) => self
                .tab_index(number)
                .and_then(|index| self.tabs.get(index))
                .map_or_else(|| "a tab".into(), super::QueryTab::name),
            Place::Converse(_) => "the conversation".into(),
            Place::Question(id) => {
                let all = self.questions.view.read(cx).all();
                let found = all.iter().find(|q| Some(q.id) == id);
                named(found.map(|q| &*q.name), "Questions")
            }
            Place::Dashboard(id) => {
                let all = self.dashboards.view.read(cx).all();
                let found = all.iter().find(|d| Some(d.id) == id);
                named(found.map(|d| &*d.board.name), "Dashboards")
            }
            Place::Page(Surface::Optimise) => "Optimise".into(),
            Place::Page(Surface::Lake) => "Lake".into(),
            Place::Page(_) => "Monitor".into(),
        }
    }

    /// ‹ and ›, in the title bar: always in one place, faint while there is
    /// nowhere to go.
    pub(super) fn arrows(&self, palette: &Palette, cx: &App) -> [AnyElement; 2] {
        let arrow = |id: &'static str, which, way, keys, action: fn() -> Box<dyn gpui::Action>| {
            let inside = way == Way::Back
                && self.questions_shown()
                && self.questions.view.read(cx).is_looking_into();
            let to = if inside {
                Some("the answer it came from".into())
            } else {
                let next = self.trail.next(way, |place| self.is_there(place, cx));
                next.map(|place| self.called(place, cx))
            };
            let Some(to) = to else {
                return icon_button(id, which, palette.border, palette)
                    .cursor_default()
                    .into_any_element();
            };
            let word = if way == Way::Back { "Back" } else { "Forward" };
            icon_button(id, which, palette.chip_text, palette)
                .debug_selector(move || id.to_owned())
                .tooltip(tip(format!("{word} to {to}"), Some(keys)))
                .on_click(move |_, window, cx| window.dispatch_action(action(), cx))
                .into_any_element()
        };
        [
            arrow("go-back", Icon::ChevronLeft, Way::Back, "⌘[", || {
                Box::new(GoBack)
            }),
            arrow("go-forward", Icon::ChevronRight, Way::Ahead, "⌘]", || {
                Box::new(GoForward)
            }),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TAB: Place = Place::Tab(1);
    const TALK: Place = Place::Converse(Some(7));
    const ASKED: Place = Place::Question(Some(3));

    fn walked(places: &[Place]) -> Trail {
        places.iter().fold(Trail::default(), |mut trail, place| {
            trail.note(*place);
            trail.note(*place); // drawn again where it is
            trail
        })
    }

    #[test]
    fn back_and_forward_go_over_the_same_places() {
        let mut trail = walked(&[TAB, TALK, ASKED]);
        let all = |_| true;
        assert_eq!(trail.take(Way::Ahead, all), None);
        assert_eq!(trail.take(Way::Back, all), Some(TALK));
        trail.note(TALK);
        assert_eq!(trail.take(Way::Back, all), Some(TAB));
        assert_eq!(trail.take(Way::Back, all), None);
        assert_eq!(trail.take(Way::Ahead, all), Some(TALK));
        // Somewhere new: what was ahead is no longer on the way.
        trail.note(TALK);
        trail.note(TAB);
        assert_eq!(trail.next(Way::Ahead, all), None);
        assert_eq!(trail.next(Way::Back, all), Some(TALK));
    }

    #[test]
    fn a_bar_that_leads_back_is_followed_as_back() {
        let mut trail = walked(&[TALK, ASKED]);
        trail.returning = true;
        trail.note(TALK);
        assert_eq!(trail.next(Way::Back, |_| true), None);
        assert_eq!(trail.next(Way::Ahead, |_| true), Some(ASKED));
    }

    #[test]
    fn questions_know_the_dashboard_they_were_come_to_from() {
        const BOARD: Place = Place::Dashboard(Some(4));
        let shelf = Place::Question(None);
        let from = |places: &[Place]| walked(places).dashboard_before();
        assert_eq!(from(&[TAB, BOARD, shelf, ASKED]), Some(MadeFor(Some(4))));
        assert_eq!(from(&[BOARD, TAB, ASKED]), None);
        assert_eq!(from(&[ASKED]), None);
    }

    #[test]
    fn what_is_gone_is_passed_over_and_a_new_thread_is_where_it_was() {
        let mut trail = walked(&[TALK, TAB, ASKED]);
        assert_eq!(trail.take(Way::Back, |place| place != TAB), Some(TALK));
        let talked = walked(&[TAB, Place::Converse(None), TALK]);
        assert_eq!(talked.back, [TAB]);
        let far: Vec<Place> = (0..200).map(Place::Tab).collect();
        assert_eq!(walked(&far).back.len(), LONGEST);
    }
}
