//! What moves, and only because something happened: a Refresh turns while
//! it reads, and "Reading…" waits a moment before it is said. Each ends by
//! itself, so a window nobody touches draws nothing, and none of it plays
//! where the Mac is set to reduce motion.
//!
//! A page never fades: one that starts unseen shows what is behind the
//! window first, a flash at every change of tab. It is there whole from its
//! first frame, and what the two have in common stays where it is. One
//! still being read leaves the page before it in place for a moment
//! ([`Held`]).

use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt as _, App, ClickEvent, Context, ElementId, IntoElement, RenderOnce,
    SharedString, Styled, Task, Transformation, Window, div, prelude::*, px, radians, rgb, svg,
};

use crate::assets::Icon;
use crate::theme;
use crate::theme::size::{ICON, ICON_BUTTON, RADIUS};
use crate::ui::tip;

/// How long a page that has nothing to show yet leaves the one before it in
/// place: most reads are in by then, and a longer one is worth seeing.
const HELD: Duration = Duration::from_millis(200);
/// One turn of a Refresh.
const TURN: Duration = Duration::from_millis(650);
/// How long a read may take before it is worth saying so, and how long
/// the words then take to come.
const PATIENCE: Duration = Duration::from_millis(250);
const SAID: Duration = Duration::from_millis(150);
/// How often what moves for as long as something works is drawn, in a
/// second. Each frame draws the whole window, for as long as a model takes:
/// at the display's own rate, that is up to ten times the work for no more sense.
pub const WORKING_FPS: f32 = 12.;
/// How much of what is shown is left while its next answer is awaited.
const WAITS: f32 = 0.45;

/// `words` about something being read, said only once it has taken long
/// enough to wonder: a quick read shows nothing, instead of a flash.
pub fn soon<E>(id: impl Into<ElementId>, words: E) -> impl IntoElement
where
    E: Styled + IntoElement + 'static,
{
    let whole = (PATIENCE + SAID).as_secs_f32();
    words.with_animation(id, Animation::new(PATIENCE + SAID), move |words, t| {
        let since = t.mul_add(whole, -PATIENCE.as_secs_f32());
        words.opacity((since / SAID.as_secs_f32()).clamp(0., 1.))
    })
}

/// What is shown while its next answer is worked out: as it is for a
/// moment, then faded, so an old figure is never taken for the new one.
pub fn waiting<E>(id: impl Into<ElementId>, shown: E) -> impl IntoElement
where
    E: Styled + IntoElement + 'static,
{
    let whole = (PATIENCE + SAID).as_secs_f32();
    shown.with_animation(id, Animation::new(PATIENCE + SAID), move |shown, t| {
        let since = t.mul_add(whole, -PATIENCE.as_secs_f32());
        let gone = (since / SAID.as_secs_f32()).clamp(0., 1.);
        shown.opacity(gone.mul_add(WAITS - 1., 1.))
    })
}

/// Which page to draw while the one asked for is being read: the one before
/// it, for a moment, so the change is one frame and never an empty page and
/// then a full one.
pub struct Held<T> {
    /// Drawn last with something to show.
    last: Option<T>,
    /// Since when `last` stands in for another, and what draws again once
    /// it has for long enough.
    since: Option<(Instant, Task<()>)>,
}

impl<T> Default for Held<T> {
    fn default() -> Self {
        Self {
            last: None,
            since: None,
        }
    }
}

impl<T: Clone + PartialEq> Held<T> {
    /// What to draw at `now` when `asked` is asked for and is `read` or
    /// still has nothing to show. `wake` draws again after so long.
    pub fn draw(
        &mut self,
        asked: T,
        read: bool,
        now: Instant,
        wake: impl FnOnce(Duration) -> Task<()>,
    ) -> T {
        if read {
            // Kept to stand in for the next: a page is a cheap handle.
            self.last = Some(asked.clone());
            self.since = None;
            return asked;
        }
        let Some(last) = self.last.as_ref().filter(|last| **last != asked) else {
            return asked;
        };
        let since = self.since.get_or_insert_with(|| (now, wake(HELD))).0;
        if now.saturating_duration_since(since) < HELD {
            return last.clone(); // the same cheap handle
        }
        self.last = None;
        self.since = None;
        asked
    }

    /// Nothing stands in for what is drawn next.
    pub fn forget(&mut self) {
        self.last = None;
        self.since = None;
    }
}

/// Draws the view again `after` so long: what [`Held::draw`] waits on.
pub fn draw_again<V: 'static>(after: Duration, cx: &Context<V>) -> Task<()> {
    cx.spawn(async move |view, cx| {
        cx.background_executor().timer(after).await;
        view.update(cx, |_, cx| cx.notify()).ok(); // closed meanwhile
    })
}

/// Where a Refresh's arrow is in its turn.
#[derive(Debug, Default)]
struct Turning {
    /// When it began; `None` while it is still.
    since: Option<Instant>,
    /// The whole turn it stops at, once what it reads is in.
    ends: Option<f32>,
}

impl Turning {
    /// How far round it is at `now`, in turns, while `busy`; `None` once
    /// it is still. It always ends on a whole turn, so a quick read is one
    /// full turn and a slow one never stops askew.
    fn at(&mut self, now: Instant, busy: bool) -> Option<f32> {
        if busy && self.since.is_none() {
            self.since = Some(now);
        }
        let since = self.since?;
        let turns = now.saturating_duration_since(since).as_secs_f32() / TURN.as_secs_f32();
        if busy {
            self.ends = None;
        } else {
            let ends = *self.ends.get_or_insert_with(|| turns.ceil().max(1.));
            if turns >= ends {
                *self = Self::default();
                return None;
            }
        }
        // Each turn starts and ends gently.
        let part = turns.fract();
        let eased = part * part * 2.0_f32.mul_add(-part, 3.);
        Some(turns.floor() + eased)
    }
}

type Press = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Read it again: the one Refresh, the same on every page. Its arrow turns
/// while it reads, and a press meanwhile does nothing.
#[derive(IntoElement)]
pub struct Refresh {
    id: ElementId,
    selector: SharedString,
    says: &'static str,
    busy: bool,
    on_click: Option<Press>,
}

impl Refresh {
    /// `says` is what it reads again, in its tooltip.
    pub fn new(id: impl Into<SharedString>, says: &'static str) -> Self {
        let selector = id.into();
        Self {
            // The element's and the tests' name are one, shared.
            id: ElementId::Name(selector.clone()),
            selector,
            says,
            busy: false,
            on_click: None,
        }
    }

    #[must_use]
    pub const fn busy(mut self, busy: bool) -> Self {
        self.busy = busy;
        self
    }

    #[must_use]
    pub fn on_click(
        mut self,
        press: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(press));
        self
    }
}

impl RenderOnce for Refresh {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = theme::palette(cx);
        let Self {
            id,
            selector,
            says,
            busy,
            on_click,
        } = self;
        let still = cx.reduce_motion();
        let turning = window.use_keyed_state(id.clone(), cx, |_, _| Turning::default());
        let turned = if still {
            None
        } else {
            turning.update(cx, |turning, _| turning.at(Instant::now(), busy))
        };
        if turned.is_some() {
            window.request_animation_frame();
        }
        let (hover, pressed) = (palette.hover_side, palette.line);
        div()
            .id(id)
            .debug_selector(move || selector.to_string())
            .size(px(ICON_BUTTON))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(RADIUS))
            .cursor_pointer()
            .when(still && busy, |d| d.opacity(0.5))
            .hover(move |s| s.bg(rgb(hover)))
            .active(move |s| s.bg(rgb(pressed)))
            .child(
                svg()
                    .path(Icon::Retry.path())
                    .size(px(ICON))
                    .flex_none()
                    .text_color(rgb(palette.muted))
                    .when_some(turned, |arrow, turned| {
                        let round = turned.fract() * std::f32::consts::TAU;
                        arrow.with_transformation(Transformation::rotate(radians(round)))
                    }),
            )
            .tooltip(tip(says, None))
            .when_some(on_click.filter(|_| !busy), |d, press| {
                d.on_click(move |event, window, cx| {
                    // It turns even where the read ends before the next frame.
                    turning.update(cx, |turning, cx| {
                        turning.since.get_or_insert_with(Instant::now);
                        cx.notify();
                    });
                    press(event, window, cx);
                })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refresh_ends_on_a_whole_turn() {
        let start = Instant::now();
        let after = |turns: f32| start + TURN.mul_f32(turns);
        let mut turning = Turning::default();
        assert_eq!(turning.at(start, false), None, "still until pressed");
        assert!(turning.at(start, true).is_some());
        // Read at once: it goes on to the end of its first turn.
        assert!(turning.at(after(0.1), false).is_some());
        assert!(turning.at(after(0.9), false).is_some());
        assert_eq!(turning.at(after(1.01), false), None);

        // A slow read: it stops at the end of the turn the read ended in.
        let mut turning = Turning::default();
        turning.at(start, true);
        turning.at(after(2.4), true);
        assert!(turning.at(after(2.5), false).is_some());
        assert!(turning.at(after(2.95), false).is_some());
        assert_eq!(turning.at(after(3.05), false), None);

        // Read again before it stopped: it goes on turning.
        let mut turning = Turning::default();
        turning.at(start, true);
        turning.at(after(0.5), false);
        assert!(turning.at(after(1.5), true).is_some());
        assert!(turning.at(after(1.9), false).is_some());
    }

    #[test]
    fn it_only_ever_turns_forward() {
        let start = Instant::now();
        let mut turning = Turning::default();
        let mut last = 0.;
        for step in 0..60_u32 {
            let at = turning
                .at(start + Duration::from_millis(u64::from(step) * 40), true)
                .unwrap();
            assert!(at >= last, "{at} after {last}");
            last = at;
        }
    }

    /// A table opened from the list drew an empty page for a frame before
    /// its columns came, which was seen as a flicker.
    #[test]
    fn the_page_before_stays_until_the_next_is_read() {
        let start = Instant::now();
        let after = |millis| start + Duration::from_millis(millis);
        let wake = |_| Task::ready(());
        let mut held = Held::default();
        assert_eq!(held.draw("orders", false, start, wake), "orders");
        assert_eq!(held.draw("orders", true, after(10), wake), "orders");

        // Another, read soon: the change is one step.
        assert_eq!(held.draw("users", false, after(1_000), wake), "orders");
        assert_eq!(held.draw("users", true, after(1_020), wake), "users");

        // One read slowly is shown as being read, and stays so.
        assert_eq!(held.draw("events", false, after(2_000), wake), "users");
        assert_eq!(held.draw("events", false, after(2_199), wake), "users");
        assert_eq!(held.draw("events", false, after(2_200), wake), "events");
        assert_eq!(held.draw("events", false, after(2_300), wake), "events");

        // What is shown, read again, is itself.
        assert_eq!(held.draw("events", true, after(3_000), wake), "events");
        assert_eq!(held.draw("events", false, after(3_100), wake), "events");
        held.forget();
        assert_eq!(held.draw("orders", false, after(3_200), wake), "orders");
    }
}
