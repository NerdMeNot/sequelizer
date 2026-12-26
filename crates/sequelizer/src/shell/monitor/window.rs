//! Monitor in its window: the section's hold, what its events do, and
//! the query tab the SQL that ends a session is opened in.

use gpui::{
    AnyElement, Context, Div, Entity, Focusable as _, SharedString, Subscription, Window, div,
    prelude::*, px, rgb,
};
use sequelizer_engine::monitor::Now;
use sequelizer_engine::{Dialect, Surface};

use super::{Ending, Monitor, MonitorEvent};
use crate::assets::Icon;
use crate::db::end_session_sql;
use crate::local::Local;
use crate::shell::{QueryTab, Shell, came};
use crate::theme::Palette;
use crate::theme::size::{S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, icon};
use crate::units::clock;

/// The section, kept while other sections are shown.
pub(in crate::shell) struct MonitorHold {
    pub view: Entity<Monitor>,
    /// The conversation whose link led here, until gone back to.
    pub came: Option<came::CameFrom>,
    _events: Subscription,
}

impl MonitorHold {
    pub(in crate::shell) fn new(
        optimise: &crate::shell::optimise::window::OptimiseHold,
        window: &Window,
        cx: &mut Context<Shell>,
    ) -> Self {
        let optimise = optimise.view.clone(); // a cheap reference
        let view = cx.new(|cx| Monitor::new(optimise, cx));
        let events = cx.subscribe_in(&view, window, Shell::on_monitor);
        Self {
            view,
            came: None,
            _events: events,
        }
    }
}

/// What a query tab knows of the session its SQL ends.
pub(in crate::shell) struct FromMonitor {
    ending: Ending,
    /// When it ran, as the clock says; empty until that is known.
    ran: Option<SharedString>,
    /// Nothing else ran here since.
    newest: bool,
}

/// The SQL, with what it does said over it.
fn sql_of(dialect: Dialect, ending: &Ending) -> String {
    let Ending { pid, open, waiting } = ending;
    let undoes = if *open {
        " Its open change rolls back"
    } else {
        ""
    };
    let goes_on = match (waiting, open) {
        (0, true) => ".".to_owned(),
        (0, false) => String::new(),
        (n, _) => {
            let who = if *n == 1 {
                "the session waiting on it goes".to_owned()
            } else {
                format!("the {n} sessions waiting on it go")
            };
            if *open {
                format!(",\n-- and {who} on.")
            } else {
                format!("\n-- Then {who} on.")
            }
        }
    };
    format!(
        "-- Ends session {pid}.{undoes}{goes_on}\n{};",
        end_session_sql(dialect, *pid)
    )
}

impl Shell {
    pub(in crate::shell) fn monitor_shown(&self) -> bool {
        self.surface == Surface::Monitor
    }

    /// Shows Monitor, read at once.
    pub(in crate::shell) fn open_monitor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.surface = Surface::Monitor;
        self.refresh_tray(cx);
        let view = &self.monitor.view;
        view.update(cx, |view, cx| view.look_again(cx));
        view.read(cx).focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// Tells Monitor which server the window is on.
    pub(in crate::shell) fn place_monitor(&self, cx: &mut Context<Self>) {
        if let Some(place) = self.place_here() {
            self.monitor
                .view
                .update(cx, |view, cx| view.set_place(place, cx));
        }
    }

    /// The SQL that ends a session, in a query tab that follows what comes
    /// of it. Nothing runs until the person runs it.
    pub(in crate::shell) fn open_ending(
        &mut self,
        ending: Ending,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_tab(&sql_of(self.can().dialect, &ending), window, cx);
        if let Some(tab) = self.tabs.last_mut() {
            tab.title = Some(format!("End session {}", ending.pid).into());
            tab.ends = Some(Box::new(FromMonitor {
                ending,
                ran: None,
                newest: false,
            }));
        }
        cx.notify();
    }

    fn on_monitor(
        &mut self,
        view: &Entity<Monitor>,
        event: &MonitorEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            // The tab's own.
            MonitorEvent::End(ending) => self.open_ending(ending.clone(), window, cx),
            MonitorEvent::Ask(asked) => {
                self.ask_about(None, window, cx);
                if self.converse_shown() {
                    self.assistant
                        .update(cx, |assistant, cx| assistant.compose(asked, cx));
                }
            }
            MonitorEvent::Optimise => self.open_optimise(window, cx),
            MonitorEvent::Read => {
                // The dot on the rail says what was just read, not what
                // was a minute ago.
                if let Some(found) = view.read(cx).now().and_then(Now::trouble) {
                    self.watched(found, cx);
                }
                // The tab that ended a session says how that went.
                cx.notify();
            }
        }
    }

    /// A statement of tab `number` ran: if it was the one that ends a
    /// session, Monitor looks whether it is gone.
    pub(in crate::shell) fn ran_for_monitor(
        &mut self,
        number: u32,
        sql: &str,
        cx: &mut Context<Self>,
    ) {
        let dialect = self.can().dialect;
        let tab = self.tabs.iter_mut().find(|tab| tab.number == number);
        let Some(ends) = tab.and_then(|tab| tab.ends.as_mut()) else {
            return;
        };
        ends.newest = sql.contains(&end_session_sql(dialect, ends.ending.pid));
        if !ends.newest {
            return;
        }
        ends.ran = Some(SharedString::default());
        self.monitor.view.update(cx, Monitor::look_after);
        let asking = cx
            .global::<Local>()
            .ask(|store| store.local_offset().unwrap_or(0));
        cx.spawn(async move |shell, cx| {
            let at = crate::shell::optimise::now() + asking.await.unwrap_or(0);
            shell
                .update(cx, |shell, cx| {
                    let tab = shell.tabs.iter_mut().find(|tab| tab.number == number);
                    if let Some(ends) = tab.and_then(|tab| tab.ends.as_mut()) {
                        ends.ran = Some(clock(at).into());
                        cx.notify();
                    }
                })
                // The window closed meanwhile.
                .ok();
        })
        .detach();
    }

    /// The bar over Monitor when an answer's link led here.
    pub(in crate::shell) fn monitor_came_bar(
        &self,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let came = self.monitor.came.as_ref()?;
        if !self.conversation_led_here() {
            return None;
        }
        self.way_back(came, palette, cx, Self::leave_monitor)
    }

    /// Back to the conversation that led to Monitor.
    pub(in crate::shell) fn leave_monitor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(came) = self.monitor.came.take() {
            self.back_to(&came, window, cx);
        }
    }

    /// The bar over a tab whose SQL came from Monitor.
    pub(in crate::shell) fn monitor_bar(
        &self,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let said = match &self.active_tab()?.ends.as_ref()?.ran {
            Some(at) if !at.is_empty() => format!("From Monitor. Ran at {at}."),
            Some(_) => "From Monitor. Ran just now.".to_owned(),
            None => "From Monitor. Nothing has run.".to_owned(),
        };
        let back = |shell: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            shell.returning();
            shell.open_monitor(window, cx);
        };
        Some(came::bar_back(Icon::Pulse, said.into(), palette, cx, back))
    }

    /// Under the editor in place of rows: whose word it is before it is
    /// run, and what came of it after.
    pub(in crate::shell) fn monitor_under(
        &self,
        tab: &QueryTab,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let ends = tab.ends.as_ref()?;
        if ends.newest && tab.running.is_none() {
            return Some(self.how_it_went(&ends.ending, palette, cx));
        }
        if Self::has_results(tab, cx) {
            return None;
        }
        let login = self.link.connection()?.user();
        let note = format!(
            "The server decides whether {login} may run it. If not, its answer shows here."
        );
        Some(
            middle(palette)
                .text_color(rgb(palette.muted))
                .child(note)
                .into_any_element(),
        )
    }

    fn how_it_went(&self, ending: &Ending, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let (title, said) = outcome(ending, self.monitor.view.read(cx));
        let done = title.ends_with(" ended");
        middle(palette)
            .debug_selector(|| "monitor-ended".to_owned())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .title()
                    .when(done, |d| d.child(icon(Icon::Check, S4, palette.ok)))
                    .child(title),
            )
            .child(div().text_color(rgb(palette.muted)).child(said))
            .child(
                div().pt(px(S3)).child(
                    Button::new("look-at-monitor", "Look at Monitor")
                        .icon(Icon::Pulse)
                        .render(palette)
                        .debug_selector(|| "look-at-monitor".to_owned())
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.open_monitor(window, cx);
                        })),
                ),
            )
            .into_any_element()
    }
}

fn middle(palette: &Palette) -> Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(S2))
        .bg(rgb(palette.work))
}

/// What came of ending a session, as the server was read after.
fn outcome(ending: &Ending, view: &Monitor) -> (String, String) {
    let pid = ending.pid;
    let Some(now) = view.now().filter(|_| !view.looks_after()) else {
        return (
            format!("Session {pid} was told to end"),
            "Looking whether it has.".to_owned(),
        );
    };
    if now.activity.session(pid).is_some() {
        return (
            format!("Session {pid} is still there"),
            "It goes once its open change is undone, or it was never the server\u{2019}s to end."
                .to_owned(),
        );
    }
    let undone = if ending.open {
        "Its open change was undone."
    } else {
        "It had no change open."
    };
    let went = match (ending.waiting, now.activity.waiting()) {
        (0, _) => String::new(),
        (1, 0) => " The session waiting on it went on.".to_owned(),
        (n, 0) => format!(" The {n} sessions waiting on it went on."),
        (_, 1) => " 1 session still waits, on another.".to_owned(),
        (_, n) => format!(" {n} sessions still wait, on another."),
    };
    (format!("Session {pid} ended"), format!("{undone}{went}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sql_says_what_it_does() {
        let of = |open, waiting| {
            let ending = Ending {
                pid: 4121,
                open,
                waiting,
            };
            sql_of(Dialect::Postgres, &ending)
        };
        assert_eq!(
            of(true, 3),
            "-- Ends session 4121. Its open change rolls back,\n\
             -- and the 3 sessions waiting on it go on.\n\
             SELECT pg_terminate_backend(4121);"
        );
        assert_eq!(
            of(true, 0),
            "-- Ends session 4121. Its open change rolls back.\n\
             SELECT pg_terminate_backend(4121);"
        );
        assert_eq!(
            of(false, 0),
            "-- Ends session 4121.\nSELECT pg_terminate_backend(4121);"
        );
        assert_eq!(
            of(false, 1),
            "-- Ends session 4121.\n-- Then the session waiting on it goes on.\n\
             SELECT pg_terminate_backend(4121);"
        );
    }
}
