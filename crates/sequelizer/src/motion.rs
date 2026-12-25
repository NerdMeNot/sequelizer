//! What moves, and only because something happened: a page fades in as it
//! takes another's place, a Refresh turns while it reads, and "Reading…"
//! waits a moment before it is said. Each ends by itself, so a window
//! nobody touches draws nothing, and none of it plays where the Mac is
//! set to reduce motion.

use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt as _, App, ClickEvent, ElementId, IntoElement, RenderOnce,
    SharedString, Styled, Transformation, Window, div, ease_out_quint, prelude::*, px, radians,
    rgb, svg,
};

use crate::assets::Icon;
use crate::theme;
use crate::theme::size::{ICON, ICON_BUTTON, RADIUS};
use crate::ui::tip;

/// How long a page takes to come in: seen, and never waited for.
const ARRIVE: Duration = Duration::from_millis(140);
/// One turn of a Refresh.
const TURN: Duration = Duration::from_millis(650);
/// How long a read may take before it is worth saying so, and how long
/// the words then take to come.
const PATIENCE: Duration = Duration::from_millis(250);
const SAID: Duration = Duration::from_millis(150);

/// `page` fades in when it takes the place of one with another `id`.
/// Nothing moves: its place is its own from the first frame.
pub fn arrive<E>(id: impl Into<ElementId>, page: E) -> impl IntoElement
where
    E: Styled + IntoElement + 'static,
{
    page.with_animation(
        id,
        Animation::new(ARRIVE).with_easing(ease_out_quint()),
        Styled::opacity,
    )
}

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
}
