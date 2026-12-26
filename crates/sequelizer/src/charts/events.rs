//! What the team marked as having happened, over every chart of time in
//! the windows of its database: a line where the day is, its words over
//! the plot. The one state of it, read from Sequelizer's own file.

use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    Action, App, Global, IntoElement, RenderOnce, SharedString, Styled, Window, WindowId, div,
    prelude::*, px, relative, rgb, rgba,
};
use sequelizer_context::ask::Day;
use sequelizer_context::ask::period::Stretches;
use sequelizer_store::{Error, Event, Scope};

use super::marks::faint;
use crate::local::Local;
use crate::theme;
use crate::theme::size::{HAIR, RADIUS_SMALL};
use crate::theme::ty::Type as _;
use crate::ui::tip;
use crate::units::fraction_of;

/// The room their words take over a plot.
pub(super) const OVER: f32 = 18.;
/// A line further along than this has its words before it.
const LATE: f32 = 0.8;

/// Opens the sheet an event is marked on: a new one on this day, or the
/// one of this number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Action)]
#[action(namespace = sequelizer, no_json)]
pub enum MarkEvent {
    On(Day),
    Change(i64),
}

/// The database a window is on, as the store names it.
pub type Place = (Box<str>, Box<str>);

#[derive(Default)]
struct Events {
    windows: HashMap<WindowId, Place>,
    read: HashMap<Place, Rc<[Marked]>>,
}

impl Global for Events {}

/// An event, its days read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marked {
    pub id: i64,
    pub from: Day,
    pub last: Day,
    pub words: SharedString,
}

impl Marked {
    fn of(event: &Event) -> Option<Self> {
        // Kept as days; neither needs one to count from.
        let day = |text| Day::said(text, Day::from_unix(0));
        Some(Self {
            id: event.id,
            from: day(&event.from)?,
            last: day(&event.last)?,
            words: SharedString::from(event.words.to_string()),
        })
    }

    /// "4 Oct 2026", or both its ends.
    pub fn when(&self) -> String {
        let one = |day: Day| format!("{} {}", day.short(), day.year);
        if self.from == self.last {
            one(self.from)
        } else {
            format!("{} \u{2013} {}", one(self.from), one(self.last))
        }
    }
}

/// `window` is on the database `place`: its events are read, once.
pub fn place(window: WindowId, place: Place, cx: &mut App) {
    let events = cx.default_global::<Events>();
    let known = events.read.contains_key(&place);
    // Each window names its own.
    events.windows.insert(window, place.clone());
    if !known {
        read(place, cx);
    }
}

/// The events of the database `window` is on, oldest first.
pub fn of(window: WindowId, cx: &App) -> Rc<[Marked]> {
    let found = cx.try_global::<Events>().and_then(|events| {
        let place = events.windows.get(&window)?;
        events.read.get(place).map(Rc::clone)
    });
    found.unwrap_or_else(|| Rc::from([]))
}

/// Has the store do `job` on the events of `window`'s database, then reads
/// them again for every window on it.
pub fn change(
    window: WindowId,
    job: impl FnOnce(&mut sequelizer_store::Store, Scope<'_>) -> Result<(), Error> + Send + 'static,
    cx: &App,
) {
    let place = cx.try_global::<Events>().and_then(|events| {
        // The store's thread names it too.
        events.windows.get(&window).cloned()
    });
    let (Some(place), Some(local)) = (place, cx.try_global::<Local>()) else {
        return;
    };
    let named = place.clone(); // for the job, on its thread
    local.send(move |store| {
        let (connection, database) = &named;
        let scope = Scope {
            connection,
            database,
        };
        // What isn't kept isn't there when they are read again.
        job(store, scope).ok();
    });
    read(place, cx);
}

fn read(place: Place, cx: &App) {
    let Some(local) = cx.try_global::<Local>() else {
        return;
    };
    let named = place.clone(); // for the job, on its thread
    let asked = local.ask(move |store| {
        let (connection, database) = &named;
        store.events(Scope {
            connection,
            database,
        })
    });
    cx.spawn(async move |cx| {
        let Some(Ok(events)) = asked.await else {
            return; // none are marked while the file can't be read
        };
        cx.update(|cx| {
            let marked = events.iter().filter_map(Marked::of).collect();
            cx.default_global::<Events>().read.insert(place, marked);
            cx.refresh_windows();
        });
    })
    .detach();
}

/// The part of `along` an event takes, as shares of the whole.
fn seen<'e>(
    events: &'e [Marked],
    along: &'e Stretches,
) -> impl Iterator<Item = (&'e Marked, (f32, f32))> {
    events.iter().filter_map(|event| {
        let (from, last) = along.span(event.from, event.last)?;
        Some((event, (fraction_of(from, 1.), fraction_of(last, 1.))))
    })
}

/// Those of the database `place` that happened over `times`, each in a
/// line, for whoever explains the figures.
pub fn during<'t>(
    place: &Place,
    times: impl IntoIterator<Item = &'t str>,
    cx: &App,
) -> Vec<String> {
    let events = cx.try_global::<Events>().and_then(|e| e.read.get(place));
    let Some((events, along)) = events.zip(Stretches::of(times)) else {
        return Vec::new();
    };
    seen(events, &along)
        .map(|(event, _)| format!("{}: {}", event.when(), event.words))
        .collect()
}

/// Room for their words over a plot, where there are some.
#[derive(IntoElement)]
pub(super) struct Room(pub Option<Rc<Stretches>>);

impl RenderOnce for Room {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let events = of(window.window_handle().window_id(), cx);
        let any = self
            .0
            .is_some_and(|along| seen(&events, &along).next().is_some());
        div().flex_none().when(any, |d| d.h(px(OVER)))
    }
}

/// Where an event's words stand, as shares of the plot.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Words {
    from: f32,
    wide: f32,
    /// They end at the line, not start there.
    before: bool,
}

/// Each event's words from its line to the next one's; the last one's
/// before its line where little is left after it.
fn rooms(starts: &[f32]) -> Vec<Words> {
    let turned = starts.last().copied().filter(|from| *from > LATE);
    let turned = turned.map(|line| {
        let before = starts.len().checked_sub(2).and_then(|at| starts.get(at));
        (
            before.map_or(0., |before| f32::midpoint(*before, line)),
            line,
        )
    });
    let end = turned.map_or(1., |(from, _)| from);
    let next = starts.iter().skip(1).copied().chain([1.]);
    let rooms = starts.iter().zip(next).enumerate();
    rooms
        .map(|(at, (from, next))| match turned {
            Some((start, line)) if at + 1 == starts.len() => Words {
                from: start,
                wide: line - start,
                before: true,
            },
            _ => Words {
                from: *from,
                wide: (next.min(end) - from).max(0.),
                before: false,
            },
        })
        .collect()
}

/// The lines, over the whole plot, and the words over it.
#[derive(IntoElement)]
pub(super) struct Marks {
    pub id: SharedString,
    pub along: Rc<Stretches>,
}

impl RenderOnce for Marks {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = theme::palette(cx);
        let events = of(window.window_handle().window_id(), cx);
        let seen: Vec<(&Marked, (f32, f32))> = seen(&events, &self.along).collect();
        let ink = palette.muted;
        let starts: Vec<f32> = seen.iter().map(|(_, (from, _))| *from).collect();
        let lines = starts.iter().map(|from| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(relative(*from))
                .w(px(1.))
                .bg(rgba(faint(ink, 0x90)))
        });
        let spans = seen.iter().filter(|(event, _)| event.from != event.last);
        let spans = spans.map(|(_, (from, last))| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(relative(*from))
                .w(relative((last - from).max(0.)))
                .bg(rgba(faint(ink, 0x18)))
        });
        let words = seen.iter().zip(rooms(&starts)).map(|((event, _), room)| {
            let id = event.id;
            let said = SharedString::from(format!("{}: {}", event.when(), event.words));
            div()
                .absolute()
                .top(px(-OVER))
                .h(px(OVER - HAIR))
                .left(relative(room.from))
                .w(relative(room.wide))
                .flex()
                .when(room.before, Styled::justify_end)
                .child(
                    div()
                        .id(SharedString::from(format!("{}-event-{id}", self.id)))
                        .debug_selector(move || format!("event-{id}"))
                        .max_w_full()
                        .px(px(HAIR))
                        .rounded(px(RADIUS_SMALL))
                        .truncate()
                        .caption()
                        .text_color(rgb(ink))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(palette.hover)))
                        .child(event.words.clone()) // a cheap shared string
                        .tooltip(tip(said, None))
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            window.dispatch_action(Box::new(MarkEvent::Change(id)), cx);
                        }),
                )
        });
        div()
            .absolute()
            .inset_0()
            .children(spans)
            .children(lines)
            .children(words)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_stand_between_the_lines() {
        let said = |starts: &[f32]| -> Vec<(f32, f32, bool)> {
            let rooms = rooms(starts).into_iter();
            rooms
                .map(|room| (room.from, room.wide, room.before))
                .collect()
        };
        assert_eq!(said(&[0.25, 0.5]), [(0.25, 0.25, false), (0.5, 0.5, false)]);
        // One that just happened has its words before it.
        assert_eq!(said(&[0.875]), [(0., 0.875, true)]);
        assert_eq!(said(&[0.5, 1.]), [(0.5, 0.25, false), (0.75, 0.25, true)]);
        assert_eq!(said(&[]), []);
    }
}
