//! Scrolling one way at a time. A finger moving down never moves quite
//! straight, so a wide table in a page that scrolls would drift sideways
//! with every swipe. The way a swipe sets off is the way it goes until the
//! fingers lift, its glide after that included: down moves the page,
//! plainly sideways moves only what is under it.

use std::time::{Duration, Instant};

use gpui::{
    App, Axis, Div, ElementId, Global, HitboxBehavior, IntoElement, Pixels, Point, RenderOnce,
    ScrollDelta, ScrollEvent, ScrollHandle, TouchPhase, Window, canvas, point, prelude::*, px,
};

/// How far a swipe goes before its way is known.
const DECIDED: Pixels = px(4.);
/// How many times further across than down is plainly sideways.
const PLAINLY: f32 = 1.5;
/// A pause this long, with no word of new fingers, is another swipe.
const PAUSE: Duration = Duration::from_millis(200);

/// The swipe under way: there is one pointer, so one for the whole app.
#[derive(Debug, Default)]
struct Swipe {
    axis: Option<Axis>,
    /// How far it went before its way was known.
    moved: Point<Pixels>,
    last: Option<Instant>,
}

impl Global for Swipe {}

impl Swipe {
    /// The way the swipe `delta` is part of goes; `None` until it is known.
    fn goes(&mut self, delta: Point<Pixels>, phase: TouchPhase, now: Instant) -> Option<Axis> {
        let paused = self
            .last
            .is_none_or(|last| now.saturating_duration_since(last) >= PAUSE);
        // Lifting the fingers isn't the end of it: the glide comes after.
        if phase == TouchPhase::Started || paused {
            *self = Self::default();
        }
        self.last = Some(now);
        if self.axis.is_none() {
            self.moved += delta;
            let (across, down) = (self.moved.x.abs(), self.moved.y.abs());
            if across.max(down) >= DECIDED {
                self.axis = Some(if across > down * PLAINLY {
                    Axis::Horizontal
                } else {
                    Axis::Vertical
                });
            }
        }
        self.axis
    }
}

/// How far `event` moves what scrolls both ways: along its swipe's way
/// alone, and only down or up until that is known.
pub fn one_way(event: &ScrollEvent, line: Pixels, cx: &mut App) -> Point<Pixels> {
    let delta = event.delta.pixel_delta(line);
    match way(event, delta, cx) {
        Some(Axis::Horizontal) => point(delta.x, px(0.)),
        Some(Axis::Vertical) | None => point(px(0.), delta.y),
    }
}

fn way(event: &ScrollEvent, delta: Point<Pixels>, cx: &mut App) -> Option<Axis> {
    // A wheel's clicks go one way each, and aren't part of a swipe.
    if matches!(event.delta, ScrollDelta::Lines(_)) {
        return Some(if delta.x.abs() > delta.y.abs() {
            Axis::Horizontal
        } else {
            Axis::Vertical
        });
    }
    let now = cx.background_executor().now();
    cx.default_global::<Swipe>()
        .goes(delta, event.touch_phase, now)
}

/// `holds`, scrolled sideways where what is in it is wider: only by a
/// swipe that is plainly sideways, which then moves nothing else.
pub fn across(id: impl Into<ElementId>, holds: Div) -> Across {
    Across {
        id: id.into(),
        holds,
    }
}

#[derive(IntoElement)]
pub struct Across {
    id: ElementId,
    holds: Div,
}

impl RenderOnce for Across {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // Its place is kept with the element, from frame to frame.
        let place = window.use_keyed_state(self.id.clone(), cx, |_, _| ScrollHandle::new());
        let place = place.read(cx).clone(); // a cheap handle
        let under = place.clone(); // the same one, for the listener
        // Heard before anything under or around it scrolls (a list of rows
        // inside, the page outside), so a sideways swipe is its alone.
        let hears = canvas(
            move |_, window, _| {
                let seen = under.bounds();
                (window.insert_hitbox(seen, HitboxBehavior::Normal), under)
            },
            |_, (hitbox, place), window, _| {
                let view = window.current_view();
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                    if !phase.capture() || !hitbox.should_handle_scroll(window) {
                        return;
                    }
                    let delta = event.delta.pixel_delta(window.line_height());
                    if way(event, delta, cx) != Some(Axis::Horizontal) {
                        // A page that only goes down takes a step that is
                        // all sideways for one down.
                        if delta.y == px(0.) {
                            cx.stop_propagation();
                        }
                        return;
                    }
                    cx.stop_propagation();
                    let was = place.offset();
                    let furthest = -place.max_offset().x;
                    let to = (was.x + delta.x).clamp(furthest, px(0.));
                    if to != was.x {
                        place.set_offset(point(to, was.y));
                        cx.notify(view);
                    }
                });
            },
        )
        .absolute()
        .size_full();
        self.holds
            .id(self.id)
            .relative()
            .overflow_x_hidden()
            .track_scroll(&place)
            .child(hears)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Context, TestAppContext, VisualTestContext, div, size};

    use super::*;

    /// A page taller than its window, with a table wider than it.
    struct Page {
        down: ScrollHandle,
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let table = div().w(px(900.)).h(px(200.)).child(
                div()
                    .debug_selector(|| "table".to_owned())
                    .w(px(900.))
                    .h(px(200.)),
            );
            div()
                .id("page")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.down)
                .child(across("table", div().w_full().child(table)))
                .child(div().h(px(2_000.)))
        }
    }

    fn swipe(steps: &[(f32, f32)], cx: &mut VisualTestContext) {
        for (at, (x, y)) in steps.iter().enumerate() {
            cx.simulate_event(ScrollEvent {
                position: point(px(100.), px(40.)),
                delta: ScrollDelta::Pixels(point(px(*x), px(*y))),
                touch_phase: if at == 0 {
                    TouchPhase::Started
                } else {
                    TouchPhase::Moved
                },
                ..ScrollEvent::default()
            });
            cx.run_until_parked();
        }
    }

    /// The table in a conversation went sideways with every swipe down it.
    #[gpui::test]
    fn a_swipe_moves_the_page_or_the_table_never_both(cx: &mut TestAppContext) {
        let (page, cx) = cx.add_window_view(|_, _| Page {
            down: ScrollHandle::new(),
        });
        cx.simulate_resize(size(px(400.), px(300.)));
        cx.run_until_parked();
        let at = |cx: &mut VisualTestContext| {
            let down = page.read_with(cx, |page, _| page.down.offset().y);
            (cx.debug_bounds("table").unwrap().origin.x, down)
        };
        assert_eq!(at(cx), (px(0.), px(0.)));

        // Straight down, then down as a hand does it.
        swipe(&[(0., -10.), (0., -10.)], cx);
        assert_eq!(at(cx), (px(0.), px(-20.)));
        swipe(&[(-1., 0.), (-2., -6.), (-9., -4.), (-3., -10.)], cx);
        assert_eq!(at(cx), (px(0.), px(-40.)));

        // Sideways as a hand does it: the page stays, but for the first
        // pixels, before its way is known.
        swipe(&[(-20., -3.), (-30., -8.), (-2., -9.)], cx);
        assert_eq!(at(cx), (px(-52.), px(-40.)));
        // Never past its end, nor its start.
        swipe(&[(-5_000., 0.)], cx);
        assert_eq!(at(cx).0, px(-500.));
        swipe(&[(5_000., 0.)], cx);
        assert_eq!(at(cx).0, px(0.));
    }

    #[test]
    fn a_swipe_keeps_its_way_until_another_begins() {
        let start = Instant::now();
        let after = |millis| start + Duration::from_millis(millis);
        let by = |x: f32, y: f32| point(px(x), px(y));
        let mut swipe = Swipe::default();
        let moved = TouchPhase::Moved;
        assert_eq!(swipe.goes(by(1., 0.), TouchPhase::Started, start), None);
        let down = Some(Axis::Vertical);
        assert_eq!(swipe.goes(by(3., 5.), moved, after(10)), down);
        assert_eq!(swipe.goes(by(40., 1.), moved, after(60)), down);
        // The fingers lift, and it glides on the same way.
        assert_eq!(swipe.goes(by(0., 0.), TouchPhase::Ended, after(70)), down);
        assert_eq!(swipe.goes(by(9., 2.), moved, after(80)), down);
        let across = Some(Axis::Horizontal);
        assert_eq!(
            swipe.goes(by(9., 2.), TouchPhase::Started, after(90)),
            across
        );
        // Its beginning wasn't heard: a pause says it is another.
        assert_eq!(swipe.goes(by(0., 9.), moved, after(400)), down);
        // Slanting is down: only plainly sideways is sideways.
        assert_eq!(
            swipe.goes(by(7., 5.), TouchPhase::Started, after(500)),
            down
        );
    }

    /// Everything that scrolls sideways alone does it through [`across`].
    #[test]
    fn nothing_scrolls_sideways_by_itself() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let by_itself = concat!(".overflow_x_", "scroll()");
        let mut found = Vec::new();
        let mut dirs = vec![root];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                } else if std::fs::read_to_string(&path).is_ok_and(|s| s.contains(by_itself)) {
                    found.push(path);
                }
            }
        }
        assert!(found.is_empty(), "use `across`: {found:?}");
    }
}
