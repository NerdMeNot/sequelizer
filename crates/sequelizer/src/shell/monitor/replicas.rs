//! Replicas: the servers that copy this one, how far behind each is, and
//! how that went while the person looked.

use std::collections::VecDeque;
use std::time::Duration;

use gpui::{AnyElement, Context, Div, IntoElement, ParentElement, Styled, div, px, rgb};
use sequelizer_engine::monitor::{Copied, Now, rate};

use super::Monitor;
use super::now::figure_card;
use crate::charts::over_time;
use crate::shell::flat::{card, nothing};
use crate::shell::optimise::page::page;
use crate::theme::Palette;
use crate::theme::size::{S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::units::{bytes, clock, going_on};

/// What is kept of each copy: an hour.
const KEPT: i64 = 3_600;
const CHART: f32 = 124.;
/// A copy this far behind isn't a copy of now.
const FAR: Duration = Duration::from_secs(10);

/// One copy over the last hour, in this window's memory only.
pub(super) struct Track {
    name: Box<str>,
    /// When, on the server's clock, and the seconds it was behind.
    behind: VecDeque<(i64, f64)>,
    /// The bytes sent to it, as of the newest read.
    sent: Option<(i64, u64)>,
    a_second: Option<f64>,
}

impl Track {
    /// Notes what `now` says of each copy.
    pub(super) fn follow(tracks: &mut Vec<Self>, now: &Now) {
        for copy in now.copies.iter().filter(|copy| !copy.hidden) {
            let track = if let Some(at) = tracks.iter().position(|t| t.name == copy.name) {
                tracks.get_mut(at)
            } else {
                tracks.push(Self {
                    name: Box::clone(&copy.name),
                    behind: VecDeque::new(),
                    sent: None,
                    a_second: None,
                });
                tracks.last_mut()
            };
            if let Some(track) = track {
                track.note(copy, now.at);
            }
        }
        // One not heard of for an hour isn't a copy any more.
        for track in &mut *tracks {
            let old = |(at, _): &mut (i64, f64)| now.at - *at > KEPT;
            while track.behind.pop_front_if(old).is_some() {}
        }
        tracks.retain(|track| track.sent.is_some_and(|(at, _)| now.at - at <= KEPT));
    }

    fn note(&mut self, copy: &Copied, at: i64) {
        if let Some(behind) = copy.behind {
            self.behind.push_back((at, behind.as_secs_f64()));
        }
        let sent = copy.sent.unwrap_or_default();
        self.a_second = self.sent.and_then(|(before, was)| {
            let went_by = u64::try_from(at - before).unwrap_or(0);
            rate(was, sent, Duration::from_secs(went_by))
        });
        self.sent = Some((at, sent));
    }
}

impl Monitor {
    pub(super) fn replicas_page(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let said = if self.paused() || self.failed.is_some() || self.now.is_none() {
            self.how_new()
        } else {
            "Copies of this server, and how far behind they are.".to_owned()
        };
        let mut body = Vec::new();
        if let Some(now) = self.now() {
            if let Some(upstream) = &now.upstream {
                let behind = upstream.lag.map_or_else(String::new, |lag| {
                    format!(", {} behind the one it follows", going_on(lag))
                });
                let note = card(palette)
                    .p(px(S4))
                    .child(format!("This server is itself a copy{behind}."));
                body.push(note.into_any_element());
            }
            if now.copies.is_empty() {
                body.push(nothing(
                    "No server copies this one".to_owned(),
                    "One that streams its changes from here is listed as soon as it connects, \
                     with how far behind it is.",
                    palette,
                ));
            }
            for copy in &now.copies {
                body.push(self.copy(copy, palette).into_any_element());
            }
        }
        let buttons = vec![self.pause_button(palette, cx)];
        page("monitor", "Replicas", said, buttons, body, palette).into_any_element()
    }

    fn copy(&self, copy: &Copied, palette: &Palette) -> Div {
        let name = if copy.name.is_empty() {
            "A copy without a name".to_owned()
        } else {
            copy.name.to_string()
        };
        if copy.hidden {
            return card(palette)
                .p(px(S4))
                .child(div().semibold().child(name))
                .child(div().text_color(rgb(palette.muted)).child(
                    "Only a monitoring login may see how far behind it is. Now has what an \
                     admin would run.",
                ));
        }
        let track = self.tracks.iter().find(|track| track.name == copy.name);
        let ink = palette.work_text;
        let far = copy.behind.is_some_and(|behind| behind >= FAR);
        let sent = track.and_then(|track| track.a_second);
        let whole = |bytes: f64| Duration::try_from_secs_f64(bytes).map_or(0, |b| b.as_secs());
        let figures = div()
            .flex()
            .gap(px(S3))
            .child(figure_card(
                name,
                match copy.behind {
                    None => "Not said".to_owned(),
                    Some(Duration::ZERO) => "0 s".to_owned(),
                    Some(behind) => going_on(behind),
                },
                "behind",
                if far { palette.warning } else { ink },
                palette,
            ))
            .child(figure_card(
                "Sent",
                sent.map_or_else(|| "\u{2026}".to_owned(), |sent| bytes(whole(sent))),
                "a second",
                ink,
                palette,
            ))
            .child(figure_card(
                "Kept for it",
                copy.kept.map_or_else(|| "Nothing".to_owned(), bytes),
                if copy.kept.is_some() {
                    "of log"
                } else {
                    "it has no slot"
                },
                ink,
                palette,
            ));
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(figures)
            .children(track.map(|track| self.way(track, palette)))
    }

    /// Seconds behind, as it went while this was looked at.
    fn way(&self, track: &Track, palette: &Palette) -> Div {
        let points: Vec<(i64, f64)> = track
            .behind
            .iter()
            .map(|(at, behind)| (at + self.offset, *behind))
            .collect();
        let span = points.first().zip(points.last());
        let since = match span {
            Some((first, last)) if last.0 - first.0 >= KEPT - 60 => "the last hour".to_owned(),
            Some((first, _)) => format!("since {}", clock(first.0)),
            None => "as you look".to_owned(),
        };
        let most = points.iter().max_by(|a, b| a.1.total_cmp(&b.1));
        let note = match most {
            Some((_, most)) if *most <= 0. => "It has kept up all along.".to_owned(),
            Some((at, most)) => {
                let long =
                    Duration::try_from_secs_f64(*most).map_or_else(|_| String::new(), going_on);
                format!("At most {long}, at {}.", clock(*at))
            }
            None => String::new(),
        };
        card(palette)
            .p(px(S4))
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(div().semibold().child(format!("Seconds behind, {since}")))
            .child(if points.len() > 1 {
                over_time(&points, "s behind", CHART, palette)
            } else {
                div()
                    .h(px(CHART))
                    .text_color(rgb(palette.muted))
                    .child("Drawn from the second reading on, ten seconds from now.")
            })
            .child(div().small().text_color(rgb(palette.muted)).child(note))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sequelizer_engine::sessions::Activity;

    fn now(at: i64, name: &str, behind: u64, sent: u64) -> Now {
        Now {
            at,
            login: "app".into(),
            activity: Activity::default(),
            from_memory: None,
            upstream: None,
            copies: vec![Copied {
                name: name.into(),
                behind: Some(Duration::from_secs(behind)),
                sent: Some(sent),
                kept: None,
                hidden: false,
            }],
        }
    }

    #[test]
    fn a_copy_is_followed_for_an_hour_and_no_longer() {
        let mut tracks = Vec::new();
        Track::follow(&mut tracks, &now(0, "one", 2, 0));
        Track::follow(&mut tracks, &now(10, "one", 1, 20_480));
        assert_eq!(tracks[0].behind.len(), 2);
        assert_eq!(tracks[0].a_second, Some(2_048.));
        Track::follow(&mut tracks, &now(3_605, "one", 1, 20_480));
        assert_eq!(tracks[0].behind.len(), 2, "the first is over an hour old");
        // Another in its place: the one gone is forgotten in time.
        Track::follow(&mut tracks, &now(7_300, "two", 0, 0));
        assert_eq!(tracks.len(), 1);
        assert_eq!(&*tracks[0].name, "two");
    }
}
