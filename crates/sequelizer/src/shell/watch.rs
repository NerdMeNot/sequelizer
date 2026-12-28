//! The dot on the rail that says something needs a person: sessions
//! waiting on a lock, or the server almost out of connections. One row is
//! read a minute, only while the window is in front, and never while a
//! statement runs or a transaction is open. It is turned off per
//! connection on the status bar's card, for a server that sleeps when
//! idle and costs money to wake.

use std::time::{Duration, Instant};

use gpui::{
    Context, IntoElement, ParentElement, StatefulInteractiveElement as _, Styled, Task, Window,
    div, px, rgb,
};
use sequelizer_engine::trouble::Trouble;

use super::Shell;
use crate::db::Connection;
use crate::local::Local;
use crate::theme::Palette;
use crate::theme::size::{S1, S2, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind};

const EVERY: Duration = Duration::from_mins(1);

pub(super) struct Watch {
    /// Turned off, or not known yet: nothing is read before it is.
    off: bool,
    in_front: bool,
    found: Option<Trouble>,
    read: Option<Instant>,
    /// Reading once a minute; dropped to stop.
    reading: Option<Task<()>>,
}

impl Default for Watch {
    fn default() -> Self {
        Self {
            off: true,
            in_front: false,
            found: None,
            read: None,
            reading: None,
        }
    }
}

/// The setting that says a saved connection isn't watched.
fn off_key(id: i64) -> String {
    sequelizer_store::OwnSetting::Unwatched.key(id)
}

impl Shell {
    /// Watches from now on, unless it was turned off for this connection.
    pub(super) fn start_watch(&mut self, window: &mut Window, cx: &Context<Self>) {
        // `SEQUELIZER_DEV_WATCH=1`: as if in front, for screenshots taken
        // in the background. For development, never in normal use.
        let always = crate::switches::var_os("SEQUELIZER_DEV_WATCH").is_some();
        self.watch.in_front = always || window.is_window_active();
        cx.observe_window_activation(window, move |shell, window, cx| {
            shell.watch.in_front = always || window.is_window_active();
            shell.watch_again(cx);
            if window.is_window_active() {
                shell.come_back_to(cx);
                shell.look_again(cx);
                shell.read_files_again(cx);
            }
        })
        .detach();
        let Some(id) = self.saved.as_ref().map(|saved| saved.id) else {
            self.watch.off = false;
            return;
        };
        let asking = cx
            .global::<Local>()
            .ask(move |store| store.setting(&off_key(id)));
        cx.spawn(async move |shell, cx| {
            // Unreadable: it may have been turned off, so it stays off.
            let on = matches!(asking.await, Some(Ok(None)));
            shell
                .update(cx, |shell, cx| {
                    shell.watch.off = !on;
                    shell.watch_again(cx);
                })
                .ok();
        })
        .detach();
    }

    /// Another connection, or none: what was found was the last one's.
    pub(super) fn watch_anew(&mut self, cx: &mut Context<Self>) {
        self.note_trouble(None, cx);
        self.watch.read = None;
        self.watch.reading = None;
        self.watch_again(cx);
    }

    /// Starts reading, or stops, as things now are.
    fn watch_again(&mut self, cx: &Context<Self>) {
        if self.watch.off || !self.watch.in_front || !self.is_served() {
            self.watch.reading = None;
            return;
        }
        if self.watch.reading.is_some() {
            return;
        }
        let first = self
            .watch
            .read
            .map_or(Duration::ZERO, |read| EVERY.saturating_sub(read.elapsed()));
        self.watch.reading = Some(cx.spawn(async move |shell, cx| {
            let mut wait = first;
            loop {
                cx.background_executor().timer(wait).await;
                wait = EVERY;
                let Ok(connection) = shell.update(cx, |shell, _| shell.quiet()) else {
                    return;
                };
                let Some(connection) = connection else {
                    continue;
                };
                // Not answered: what was found last stands until it is.
                let Ok(found) = connection.trouble().await else {
                    continue;
                };
                let told = shell.update(cx, |shell, cx| {
                    shell.watch.read = Some(Instant::now());
                    shell.note_trouble(Some(found), cx);
                });
                if told.is_err() {
                    return;
                }
            }
        }));
    }

    /// The connection, when nothing of the person's is in the read's way.
    pub(super) fn quiet(&self) -> Option<Connection> {
        let busy = self.txn.state().is_open() || self.tabs.iter().any(|t| t.running.is_some());
        // Another handle on the same connection, for as long as the read.
        self.connection().filter(|_| !busy).cloned()
    }

    /// Monitor, or a lake's Catalog, read the server just now: what it
    /// found stands.
    pub(super) fn watched(&mut self, found: Trouble, cx: &mut Context<Self>) {
        if !self.watch.off {
            self.note_trouble(Some(found), cx);
        }
    }

    fn note_trouble(&mut self, found: Option<Trouble>, cx: &mut Context<Self>) {
        if self.watch.found == found {
            return;
        }
        self.watch.found = found;
        let trouble = self.trouble().is_some();
        self.lake
            .view
            .update(cx, |view, cx| view.set_trouble(trouble, cx));
        cx.notify();
    }

    /// What needs a person, in a line.
    pub(super) fn trouble(&self) -> Option<String> {
        self.watch.found.as_ref().and_then(Trouble::said)
    }

    pub(super) fn switch_watch(&mut self, cx: &mut Context<Self>) {
        self.watch.off = !self.watch.off;
        let off = self.watch.off;
        if let Some(id) = self.saved.as_ref().map(|saved| saved.id) {
            cx.global::<Local>().send(move |store| {
                let kept = if off {
                    store.set_setting(&off_key(id), "yes")
                } else {
                    store.forget_setting(&off_key(id))
                };
                // Not kept, the switch lasts as long as the window.
                kept.ok();
            });
        }
        self.watch_anew(cx);
        cx.notify();
    }

    /// For tests: whether it is known to be on.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) const fn is_watched(&self) -> bool {
        !self.watch.off
    }

    /// For tests: as if a session had waited a minute.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn show_trouble(&mut self, cx: &mut Context<Self>) {
        let found = Trouble {
            waiting: 1,
            waited: 60,
            ..Trouble::default()
        };
        self.note_trouble(Some(found), cx);
    }

    /// The connection card's line about it, with its switch.
    pub(super) fn watch_line(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let (said, press) = if self.watch.off {
            ("Not checked for trouble", "Turn on")
        } else {
            ("Checked for trouble once a minute", "Turn off")
        };
        div()
            .flex()
            .items_center()
            .gap(px(S2))
            .px(px(S4))
            .pb(px(S1))
            .small()
            .child(
                div()
                    .flex_1()
                    .text_color(rgb(palette.muted))
                    .child(self.trouble().unwrap_or_else(|| said.to_owned())),
            )
            .child(
                Button::new("card-watch", press)
                    .kind(Kind::Quiet)
                    .small()
                    .render(palette)
                    .on_click(cx.listener(|shell, _, _, cx| shell.switch_watch(cx))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::off_key;

    #[test]
    fn each_connection_has_its_own_switch() {
        assert_eq!(off_key(4), "watch.off:4");
        assert_ne!(off_key(4), off_key(41));
    }
}
