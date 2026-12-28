//! Keeping hold of the window's connection, and seeing it: the boards'
//! M5 and M6.
//!
//! A connection whose socket ends (the server restarted, the network or
//! the tunnel dropped) is noticed at once, from the driver, with nothing
//! polled. The window says so over its work and reconnects by itself, with
//! growing waits and the secrets the old connection still holds, until it
//! is back or the login is refused; coming to the window, running
//! something or opening a table tries at once. Tabs, their SQL and the
//! results already read stay. Once back, the explorer and catalog are read
//! again, and a query run meanwhile runs, if that was just now.
//!
//! A connection can also be dead without a word: the Mac slept, or went to
//! another network. So the server is asked whether it is there after a
//! sleep, and as the window comes forward after a while.
//!
//! The status bar's connection opens a card: where it is connected and as
//! whom, since when, Reconnect, Close window, Edit connection, and the
//! other windows (each window holds one connection).

use std::ops::Range;
use std::time::{Duration, Instant, SystemTime};

use gpui::{
    AnyElement, Context, Div, Entity, FutureExt as _, InteractiveElement as _, IntoElement as _,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Task, Window,
    anchored, deferred, div, point, prelude::FluentBuilder as _, px, rgb,
};
use sequelizer_engine::way::Way;
use sequelizer_engine::{ConnectProblem, TlsMode, Transaction};

use super::{Link, Shell, dev_target};
use crate::assets::Icon;
use crate::connect::{Ask, plainly};
use crate::db::{Connection, Credentials, Target};
use crate::grid::ResultGrid;
use crate::io::Io;
use crate::local::Local;
use crate::theme::Palette;
use crate::theme::size::{ICON_SMALL, RADIUS_LARGE, S1, S2, S3, S4, S6, STATUS, TOOLBAR};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, badge, dot, icon, keys_chip, popover_shadow};
use crate::units;
use crate::windows;

/// The wait before the first try, doubled before each after it.
const FIRST_WAIT: Duration = Duration::from_secs(1);
/// The longest wait between two tries.
const LONGEST_WAIT: Duration = Duration::from_secs(30);
/// How long a query waits for the connection: later, whoever ran it is no
/// longer watching for it.
const WAITS: Duration = Duration::from_secs(30);
/// How long a server is given to say it is there.
const ANSWERS: Duration = Duration::from_secs(5);
/// Away from the window this long, or asleep, the server is asked first.
const AWAY: Duration = Duration::from_secs(60);
/// The card's width.
const CARD: f32 = 420.;

/// The window's hold on its connection, beyond the link itself.
#[derive(Default)]
pub(super) struct Moving {
    /// The connection dropped and is being got back.
    pub(super) lost: Option<Lost>,
    /// The connection card over the status bar, while open: the other
    /// windows' names, read as it opened.
    pub(super) card: Option<Box<[SharedString]>>,
    /// When the connection opened, for the card.
    pub(super) since: Option<SystemTime>,
    /// The window isn't connected, and wasn't before it began to be again:
    /// the bar over it stays until it is.
    pub(super) offline: bool,
    /// The server being asked whether it is there.
    asking: Option<Task<()>>,
    /// Statements run while the connection was away.
    waiting: Option<Waiting>,
    /// When the connection was last known or asked to be there.
    seen: Option<Seen>,
}

/// Statements that run once the connection is back.
struct Waiting {
    tab: u32,
    ranges: Box<[Range<usize>]>,
    /// As they were when Run was pressed: changed since, they don't run.
    sql: Box<[Box<str>]>,
    since: Instant,
}

/// A moment on two clocks: one stops while the Mac sleeps.
#[derive(Clone, Copy)]
struct Seen {
    wall: SystemTime,
    awake: Instant,
}

impl Seen {
    fn now() -> Self {
        Self {
            wall: SystemTime::now(),
            awake: Instant::now(),
        }
    }

    /// How long ago it was, and how much of that the Mac slept.
    fn ago(self) -> (Duration, Duration) {
        let awake = self.awake.elapsed();
        // A clock set back since says nothing.
        let wall = self.wall.elapsed().unwrap_or(awake);
        (wall, wall.saturating_sub(awake))
    }
}

/// A connection that dropped, while it is tried again.
pub(super) struct Lost {
    /// When it dropped, on this Mac's clock ("14:02"), once read.
    at: Option<Box<str>>,
    /// The try under way or waited for, from 1.
    attempt: u32,
    /// A try is under way, not waited for.
    trying: bool,
    /// Someone asked for it during the try under way: if that fails, the
    /// next comes soon.
    soon: bool,
    /// Why the last try failed.
    why: Option<Box<str>>,
    /// A transaction was open: the server ended it, uncommitted.
    ended_transaction: bool,
    /// The tries; replacing it stops them.
    tries: Task<()>,
}

impl Moving {
    /// The connection just answered.
    pub(super) fn is_there(&mut self) {
        self.seen = Some(Seen::now());
    }

    /// As if the Mac had slept since the connection last answered.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn slept(&mut self) {
        self.seen = Some(Seen {
            wall: SystemTime::now() - AWAY,
            awake: Instant::now(),
        });
    }

    /// The window goes to another connection: nothing waits for this one.
    pub(super) fn forget(&mut self) {
        self.asking = None;
        self.waiting = None;
        self.seen = None;
    }

    /// As a window opens on `link`.
    pub(super) fn of(link: &Link) -> Self {
        Self {
            since: matches!(link, Link::Open { .. }).then(SystemTime::now),
            offline: matches!(link, Link::Offline { .. }),
            seen: matches!(link, Link::Open { .. }).then(Seen::now),
            ..Self::default()
        }
    }
}

impl Shell {
    /// Waits, without polling, for `connection`'s socket to end; then, if
    /// it is still the window's connection, says so and reconnects.
    pub(super) fn watch_ended(connection: &Connection, cx: &Context<Self>) {
        let ended = connection.ended();
        cx.spawn(async move |shell, cx| {
            ended.await;
            // The window closed meanwhile: nobody to tell.
            shell.update(cx, Self::dropped).ok();
        })
        .detach();
    }

    /// The connection's socket ended. One the window already let go of
    /// (another database, a reconnect) ends this way too, and is ignored.
    fn dropped(&mut self, cx: &mut Context<Self>) {
        let Some(connection) = self.link.connection() else {
            return;
        };
        if connection.has_ended() {
            self.is_lost(cx);
        }
    }

    /// The window's connection is gone: says so, and gets it back.
    fn is_lost(&mut self, cx: &mut Context<Self>) {
        if self.moving.lost.is_some() {
            return;
        }
        self.moving.asking = None;
        for tab in &self.tabs {
            for grid in tab.grids() {
                grid.update(cx, ResultGrid::lost);
            }
            if let Some(view) = tab.object.as_ref().and_then(super::ObjectTab::table) {
                view.update(cx, super::TableView::let_go);
            }
        }
        let ended_transaction = self.txn.state() != Transaction::Idle;
        self.txn.ended();
        self.cursor_owner = None;
        self.moving.card = None;
        if ended_transaction {
            // What was run next belonged to the transaction.
            self.moving.waiting = None;
        }
        self.moving.lost = Some(Lost {
            at: None,
            attempt: 1,
            trying: false,
            soon: false,
            why: None,
            ended_transaction,
            tries: Self::try_again(1, FIRST_WAIT, cx),
        });
        // The time it dropped, on this Mac's clock: the store reads the
        // time zone.
        let dropped = SystemTime::now();
        let asking = cx.global::<Local>().ask(|store| store.local_offset().ok());
        cx.spawn(async move |shell, cx| {
            let Some(Some(offset)) = asking.await else {
                return;
            };
            shell
                .update(cx, |shell, cx| {
                    if let Some(lost) = &mut shell.moving.lost {
                        lost.at = clock(dropped, offset).map(Into::into);
                        cx.notify();
                    }
                })
                // The window closed meanwhile.
                .ok();
        })
        .detach();
        cx.notify();
    }

    /// Tries to reconnect, from try `from`, waiting `wait` before it and
    /// twice as long before each after it, up to [`LONGEST_WAIT`].
    fn try_again(from: u32, wait: Duration, cx: &Context<Self>) -> Task<()> {
        cx.spawn(async move |shell, cx| {
            let mut wait = wait;
            for attempt in from.. {
                cx.background_executor().timer(wait).await;
                wait = wait.saturating_mul(2).clamp(FIRST_WAIT, LONGEST_WAIT);
                let Ok(Some((ready, credentials))) =
                    shell.update(cx, |shell, cx| shell.ready_again(attempt, cx))
                else {
                    return;
                };
                let target = ready.await;
                let opening =
                    cx.update(|cx| Connection::open(cx.global::<Io>(), target, credentials));
                match opening.await {
                    Ok(connection) => {
                        // The window closed meanwhile: the connection goes.
                        shell
                            .update(cx, |shell, cx| shell.regained(connection, cx))
                            .ok();
                        return;
                    }
                    Err(error) => {
                        // A password the server no longer takes won't be
                        // taken on the next try either.
                        let refused = matches!(
                            error.connect_problem(),
                            ConnectProblem::PasswordNeeded
                                | ConnectProblem::PasswordRefused
                                | ConnectProblem::LoginRefused
                        );
                        let goes_on = shell.update(cx, |shell, cx| {
                            if shell.not_back(&error, cx) {
                                wait = FIRST_WAIT;
                            }
                            if refused {
                                shell.gave_up(cx);
                            }
                            !refused
                        });
                        // Refused, or the window closed meanwhile.
                        if !goes_on.unwrap_or(false) {
                            return;
                        }
                    }
                }
            }
        })
    }

    /// A try failed: why is said, and a query that has waited long enough
    /// is let go. Whether the next try is to come soon.
    fn not_back(&mut self, error: &crate::db::Error, cx: &mut Context<Self>) -> bool {
        let why = self
            .where_connected()
            .map(|target| plainly(error.connect_problem(), &target, &error.to_string()));
        let mut soon = false;
        if let Some(lost) = &mut self.moving.lost {
            lost.trying = false;
            lost.why = why.map(Into::into);
            soon = std::mem::take(&mut lost.soon);
        }
        self.moving
            .waiting
            .take_if(|waiting| waiting.since.elapsed() > WAITS);
        cx.notify();
        soon
    }

    /// The window came forward: a dropped connection is tried now, and one
    /// left a while is asked for.
    pub(super) fn come_back_to(&mut self, cx: &mut Context<Self>) {
        if self.moving.lost.is_some() {
            self.reconnect_now(cx);
        } else if self.moving.seen.is_some_and(|seen| seen.ago().0 > AWAY) {
            self.ask_if_there(cx);
        }
    }

    /// Asks the server whether it is there, unless something of the
    /// person's is running or open on it. No answer is a dropped
    /// connection, which the socket alone may take minutes to say.
    fn ask_if_there(&mut self, cx: &Context<Self>) {
        if self.moving.asking.is_some() || !self.is_served() {
            return;
        }
        let Some(connection) = self.quiet() else {
            return;
        };
        self.moving.asking = Some(cx.spawn(async move |shell, cx| {
            let asked = connection
                .databases()
                .with_timeout(ANSWERS, cx.background_executor())
                .await;
            // An error is an answer too, unless it is that nothing is there.
            let there = asked.is_ok_and(|answer| !answer.is_err_and(|error| error.lost()));
            shell
                .update(cx, |shell, cx| {
                    shell.moving.asking = None;
                    if there {
                        shell.moving.is_there();
                        shell.run_waiting(cx);
                    } else {
                        shell.is_lost(cx);
                    }
                })
                // The window closed meanwhile.
                .ok();
        }));
    }

    /// Whether running `ranges` has to wait for the connection: it dropped,
    /// or nobody knows since the Mac slept. They run once it is there.
    pub(super) fn waits_for_connection(
        &mut self,
        tab: u32,
        editor: &Entity<crate::editor::SqlEditor>,
        ranges: &[Range<usize>],
        cx: &mut Context<Self>,
    ) -> bool {
        self.wake(cx);
        let ended_transaction = match &self.moving.lost {
            Some(lost) => lost.ended_transaction,
            None if self.moving.asking.is_some() => false,
            None => return false,
        };
        // A statement of a transaction that ended isn't run without it.
        if !ended_transaction {
            let editor = editor.read(cx);
            self.moving.waiting = Some(Waiting {
                tab,
                ranges: ranges.into(),
                // Copies to hold against the text once the connection is back.
                sql: ranges
                    .iter()
                    .map(|range| editor.slice(range.clone()).into())
                    .collect(),
                since: Instant::now(),
            });
        }
        cx.notify();
        true
    }

    /// Something needs the connection now: a dropped one is tried at once,
    /// and one from before the Mac slept is asked for first.
    pub(super) fn wake(&mut self, cx: &mut Context<Self>) {
        if self.moving.lost.is_some() {
            self.reconnect_now(cx);
        } else if self.moving.seen.is_some_and(|seen| seen.ago().1 > ANSWERS) {
            self.ask_if_there(cx);
        }
    }

    /// Runs what waited for the connection, if that was just now and its
    /// text is still what it was.
    fn run_waiting(&mut self, cx: &mut Context<Self>) {
        let Some(waiting) = self.moving.waiting.take() else {
            return;
        };
        if waiting.since.elapsed() > WAITS {
            return;
        }
        let Some(tab) = self.tabs.iter().find(|tab| tab.number == waiting.tab) else {
            return;
        };
        let editor = Entity::clone(&tab.editor);
        let same = {
            let text = editor.read(cx).text();
            waiting
                .ranges
                .iter()
                .zip(&waiting.sql)
                .all(|(range, sql)| text.get(range.clone()) == Some(&**sql))
        };
        if same {
            self.run(waiting.tab, &editor, &waiting.ranges, cx);
        }
    }

    /// Where to connect again and with what, for try `attempt`: the same
    /// place and database, with the secrets the dropped connection holds,
    /// so nothing is read or asked again.
    fn ready_again(
        &mut self,
        attempt: u32,
        cx: &mut Context<Self>,
    ) -> Option<(impl Future<Output = Target> + use<>, Credentials)> {
        let lost = self.moving.lost.as_mut()?;
        lost.attempt = attempt;
        lost.trying = true;
        cx.notify();
        let connection = self.link.connection()?;
        let credentials = Credentials::like(&connection.spare());
        let target = Target {
            database: connection.database().into(),
            ..self.where_connected()?
        };
        Some((windows::prepared(target, cx), credentials))
    }

    /// Where the window connects: its saved connection's place, else the
    /// place it was opened at.
    pub(super) fn where_connected(&self) -> Option<Target> {
        match (&self.saved, &self.unsaved_target) {
            (Some(saved), _) => Some(windows::target_of(saved)),
            // The new attempt's own copy.
            (None, Some(target)) => Some(target.clone()),
            (None, None) => dev_target().map(|(target, _)| target),
        }
    }

    /// Connected again: the explorer, catalog and open tables read again
    /// from it; tabs and their SQL were never let go.
    fn regained(&mut self, connection: Connection, cx: &mut Context<Self>) {
        let Link::Open { label, .. } = &self.link else {
            return;
        };
        // The new link's own copy of the name.
        let label = label.clone();
        self.moving.lost = None;
        self.moving.since = Some(SystemTime::now());
        self.moving.is_there();
        let saved = self.saved.as_ref().map(|s| s.id);
        let lists = (&self.explorer, &self.saved_sql, &self.history);
        Self::opened(&connection, &label, saved, lists, cx);
        for tab in &self.tabs {
            if let Some(object) = &tab.object {
                object.reload(&connection, cx);
            }
        }
        self.link = Link::Open {
            label,
            connection: Box::new(connection),
        };
        self.place_assistant(cx);
        self.place_questions(cx);
        self.run_waiting(cx);
        cx.notify();
    }

    /// The login is refused, so trying again won't help: the window is
    /// offline, with Connect.
    fn gave_up(&mut self, cx: &mut Context<Self>) {
        let lost = self.moving.lost.take();
        self.moving.waiting = None;
        let (Link::Open { label, .. }, Some(target)) = (&self.link, self.where_connected()) else {
            return;
        };
        let at = lost
            .as_ref()
            .and_then(|lost| lost.at.as_deref())
            .map_or_else(String::new, |at| format!(" at {at}"));
        let why = format!(
            "Lost the connection{at}. {}",
            lost.as_ref()
                .and_then(|lost| lost.why.as_deref())
                .unwrap_or("The server didn’t answer.")
        );
        // On the database it was on, which may not be the one saved.
        let database = self.link.scope().database.into();
        self.link = Link::Offline {
            // The failed link's own copy of the name.
            label: label.clone(),
            why: Some(why.into()),
            target: Target { database, ..target },
        };
        self.moving.offline = true;
        cx.notify();
    }

    /// Reconnect now: the next try starts at once.
    fn reconnect_now(&mut self, cx: &mut Context<Self>) {
        let Some(lost) = &mut self.moving.lost else {
            return;
        };
        if lost.trying {
            // Left to finish.
            lost.soon = true;
            return;
        }
        let attempt = lost.attempt;
        let tries = Self::try_again(attempt, Duration::ZERO, cx);
        if let Some(lost) = &mut self.moving.lost {
            lost.tries = tries;
        }
        cx.notify();
    }

    /// Whether the connection dropped and is being got back.
    pub(super) const fn reconnecting(&self) -> Option<u32> {
        match &self.moving.lost {
            Some(lost) => Some(lost.attempt),
            None => None,
        }
    }

    /// Over the work while the connection is being got back: what was
    /// lost, the try under way, and that nothing in the tabs was.
    pub(super) fn lost_banner(&self, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let lost = self.moving.lost.as_ref()?;
        let when = lost
            .at
            .as_deref()
            .map_or_else(String::new, |at| format!(" at {at}"));
        let kept = if lost.ended_transaction {
            "The transaction you had open ended uncommitted."
        } else if self.moving.waiting.is_some() {
            "Your query runs if it’s back in a moment."
        } else {
            "This is what was last read."
        };
        let saved = self.saved.as_ref().map(|saved| saved.id);
        Some(
            div()
                .debug_selector(|| "lost-bar".to_owned())
                .flex_none()
                .h(px(TOOLBAR))
                .flex()
                .items_center()
                .gap(px(S2))
                .px(px(S4))
                .bg(rgb(palette.pending))
                .text_color(rgb(palette.warning))
                .border_b_1()
                .border_color(rgb(palette.border))
                .body()
                .child(icon(Icon::Alert, ICON_SMALL, palette.warning))
                .child(div().flex_1().min_w_0().truncate().child(format!(
                    "Lost the connection{when}. Trying again by itself. {kept}{}{}",
                    if lost.why.is_some() { " " } else { "" },
                    lost.why.as_deref().unwrap_or_default()
                )))
                .children(saved.map(|id| {
                    Button::new("lost-edit", "Edit connection")
                        .small()
                        .kind(Kind::Quiet)
                        .render(palette)
                        .on_click(cx.listener(move |_, _, _, cx| {
                            Self::show_launcher(Ask::Edit(id), cx);
                        }))
                }))
                .child(
                    Button::new("reconnect-now", "Try now")
                        .icon(Icon::Retry)
                        .small()
                        .render(palette)
                        .on_click(cx.listener(|shell, _, _, cx| shell.reconnect_now(cx))),
                ),
        )
    }

    /// Whether the window goes on without a connection, or is getting one
    /// after that.
    pub(super) const fn is_offline(&self) -> bool {
        self.moving.offline
    }

    /// Across the top of a window that isn't connected: that it isn't and
    /// why, that what is saved is here, and Connect, with the password
    /// asked for only where the server wanted it.
    pub(super) fn offline_bar(&self, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        if !self.is_offline() {
            return None;
        }
        let connecting = matches!(self.link, Link::Connecting { .. });
        let said = match &self.link {
            Link::Connecting { target, .. } => {
                format!("Connecting to {}…", target.place())
            }
            Link::Offline { why: Some(why), .. } => {
                format!("{why} Your saved work is here; the rest waits.")
            }
            Link::Offline { why: None, .. } | Link::Open { .. } => {
                "You’re offline. Your saved work is here; what needs the database waits.".to_owned()
            }
        };
        let saved = self.saved.as_ref().map(|saved| saved.id);
        let button = if connecting {
            Button::new("offline-cancel", "Cancel").small()
        } else {
            Button::new("offline-connect", "Connect")
                .kind(Kind::Primary)
                .small()
        };
        Some(
            div()
                .debug_selector(|| "offline-bar".to_owned())
                .flex_none()
                .h(px(TOOLBAR))
                .flex()
                .items_center()
                .gap(px(S2))
                .px(px(S4))
                .bg(rgb(palette.pending))
                .text_color(rgb(palette.warning))
                .border_b_1()
                .border_color(rgb(palette.border))
                .body()
                .child(icon(Icon::Alert, ICON_SMALL, palette.warning))
                .child(div().flex_1().min_w_0().truncate().child(said))
                .children(saved.map(|id| {
                    Button::new("offline-edit", "Edit connection")
                        .small()
                        .kind(Kind::Quiet)
                        .render(palette)
                        .on_click(cx.listener(move |_, _, _, cx| {
                            Self::show_launcher(Ask::Edit(id), cx);
                        }))
                }))
                .children(
                    self.asked
                        .as_ref()
                        .filter(|_| !connecting)
                        .map(|(field, _)| {
                            // An entity handle is a cheap reference.
                            div().w(px(220.)).child(field.clone())
                        }),
                )
                .child(
                    button
                        .render(palette)
                        .debug_selector(|| "offline-connect".to_owned())
                        .on_click(cx.listener(|shell, _, _, cx| shell.connect_pressed(cx))),
                ),
        )
    }

    /// `SEQUELIZER_DEV_OFFLINE=converse|dashboards|questions`: that
    /// section, with what is newest there opened, in a window opened
    /// without connecting. For development, never in normal use.
    pub(super) fn dev_offline(&self, window: &Window, cx: &Context<Self>) {
        let section = crate::switches::var("SEQUELIZER_DEV_OFFLINE").unwrap_or_default();
        if !self.is_offline() || section.len() < 2 {
            return;
        }
        cx.spawn_in(window, async move |shell, cx| {
            // Once the store's lists are read.
            cx.background_executor().timer(Duration::from_secs(1)).await;
            shell
                .update_in(cx, |shell, window, cx| match &*section {
                    "converse" => shell.open_converse(window, cx),
                    "dashboards" => {
                        let view = shell.dashboards.view.read(cx);
                        let first = view.tiles(cx).next().map(|(on, ..)| on.id);
                        if let Some(id) = first {
                            shell.show_dashboard(id, window, cx);
                        }
                    }
                    _ => {
                        let first = shell.questions.view.read(cx).all().first().map(|q| q.id);
                        if let Some(id) = first {
                            shell.show_question(id, window, cx);
                        }
                    }
                })
                // The window closed meanwhile.
                .ok();
        })
        .detach();
    }

    /// The bar's button: Connect, with the password typed if one was
    /// wanted; or, while it is connecting, Cancel.
    fn connect_pressed(&mut self, cx: &mut Context<Self>) {
        if let Link::Connecting { label, target, .. } = &self.link {
            // Replacing the link lets the attempt go.
            self.link = Link::Offline {
                label: label.clone(),
                why: None,
                target: target.clone(),
            };
            cx.notify();
        } else if self.asked.is_some() {
            self.connect_asked(cx);
        } else {
            self.reconnect(cx);
        }
    }

    // ---- The connection card ----

    /// Opens or closes the card over the status bar.
    pub(super) fn toggle_card(&mut self, cx: &mut Context<Self>) {
        self.moving.card = match self.moving.card {
            Some(_) => None,
            None => Some(windows::others(cx.entity_id(), cx).into()),
        };
        cx.notify();
    }

    /// The card: this window's connection, and the other windows.
    pub(super) fn connection_card(
        &self,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let others = self.moving.card.as_ref()?;
        let card = div()
            .id("connection-card")
            .w(px(CARD))
            .flex()
            .flex_col()
            .bg(rgb(palette.work))
            .border_1()
            .border_color(rgb(palette.border))
            .rounded(px(RADIUS_LARGE))
            .shadow(popover_shadow(palette))
            .text_color(rgb(palette.work_text))
            .on_mouse_down_out(cx.listener(|shell, _, _, cx| {
                shell.moving.card = None;
                cx.notify();
            }))
            .child(self.card_head(palette))
            .child(self.card_facts(palette))
            .child(self.card_buttons(palette, cx))
            .child(card_others(others, palette))
            .children(self.is_served().then(|| self.watch_line(palette, cx)))
            .child(
                div()
                    .px(px(S4))
                    .pb(px(S3))
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child(
                        "This window holds this connection only: closing it closes the \
                         connection, and other windows stay.",
                    ),
            );
        Some(
            deferred(
                anchored()
                    .anchor(gpui::Anchor::BottomLeft)
                    .offset(point(px(-S1), px(-(STATUS / 2. + S2))))
                    .child(card),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }

    /// The card's head: the connection, its environment and its state,
    /// and where and how it is connected.
    fn card_head(&self, palette: &Palette) -> Div {
        let environment = self.environment();
        let hue = environment.map_or(palette.muted, |e| palette.hue(e.hue));
        let (state, ink) = match (&self.link, &self.moving.lost) {
            (_, Some(_)) => ("Reconnecting…", palette.amber),
            (Link::Open { .. }, None) => ("Connected", palette.ok),
            (Link::Connecting { .. }, None) => ("Connecting…", palette.amber),
            (Link::Offline { .. }, None) => ("Not connected", palette.danger),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S1))
            .px(px(S4))
            .py(px(S3))
            .border_b_1()
            .border_color(rgb(palette.border))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(dot(hue, 8.))
                    .child(div().body().semibold().child(self.connection_name()))
                    .children(environment.map(|e| badge(e.name.to_string(), hue)))
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(S1))
                            .caption()
                            .semibold()
                            .text_color(rgb(ink))
                            .child(dot(ink, 6.))
                            .child(state),
                    ),
            )
            .children(self.where_said().map(|place| {
                div()
                    .caption()
                    .mono()
                    .text_color(rgb(palette.muted))
                    .child(place)
            }))
    }

    /// How long it has been connected, and the tabs on it.
    fn card_facts(&self, palette: &Palette) -> Div {
        let since = self
            .moving
            .since
            .filter(|_| self.link.connection().is_some())
            .and_then(|since| since.elapsed().ok())
            .map(|took| for_how_long(took.as_secs()));
        let fact = |label: &'static str, value: String| {
            div()
                .flex()
                .flex_col()
                .child(div().caption().text_color(rgb(palette.muted)).child(label))
                .child(div().body().semibold().tabular().child(value))
        };
        div()
            .flex()
            .gap(px(S6))
            .px(px(S4))
            .py(px(S2))
            .border_b_1()
            .border_color(rgb(palette.border))
            .children(since.map(|since| fact("Connected", since)))
            .child(fact("Tabs", self.tabs.len().to_string()))
    }

    /// Reconnect, Close window, and Edit connection for a saved one.
    fn card_buttons(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let saved = self.saved.as_ref().map(|s| s.id);
        div()
            .flex()
            .items_center()
            .gap(px(S2))
            .px(px(S4))
            .py(px(S2))
            .border_b_1()
            .border_color(rgb(palette.border))
            .child(
                Button::new("card-reconnect", "Reconnect")
                    .small()
                    .render(palette)
                    .on_click(cx.listener(|shell, _, window, cx| {
                        shell.moving.card = None;
                        shell.reconnect_any(window, cx);
                    })),
            )
            .child(
                Button::new("card-close", "Close window")
                    .small()
                    .keys("⇧⌘W")
                    .render(palette)
                    .on_click(cx.listener(|shell, _, window, cx| {
                        shell.moving.card = None;
                        shell.close_window(window, cx);
                    })),
            )
            .child(div().flex_1())
            .children(saved.map(|id| {
                Button::new("card-edit", "Edit connection")
                    .small()
                    .kind(Kind::Quiet)
                    .render(palette)
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        shell.moving.card = None;
                        Self::show_launcher(Ask::Edit(id), cx);
                    }))
            }))
    }

    /// Where the window is connected and how: "db.internal:5432 · as
    /// `app_analyst` · PostgreSQL 16.4 · TLS verified".
    fn where_said(&self) -> Option<String> {
        let connection = self.link.connection();
        let (place, tls, bastion) = match (&self.saved, &self.unsaved_target) {
            (Some(saved), _) => (
                windows::place_of(saved),
                // A file has no wire to encrypt.
                (!saved.host.is_empty()).then_some(saved.tls),
                saved.way.as_ref().map(Way::described),
            ),
            (None, Some(target)) => (target.place(), None, None),
            (None, None) => return None,
        };
        let parts = [
            Some(place),
            connection
                .filter(|c| !c.user().is_empty())
                .map(|c| format!("as {}", c.user())),
            connection.map(Connection::engine_said),
            tls.map(|tls| {
                match tls {
                    TlsMode::Off => "TLS off",
                    TlsMode::Require => "TLS, certificate not checked",
                    TlsMode::Verify => "TLS verified",
                }
                .to_owned()
            }),
            bastion.map(|host| format!("through {host}")),
        ];
        Some(parts.into_iter().flatten().collect::<Vec<_>>().join(" · "))
    }

    /// ⌘K's Reconnect: now, if it dropped; afresh otherwise.
    pub(super) fn reconnect_any(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.moving.lost.is_some() {
            self.reconnect_now(cx);
        } else {
            self.connect_afresh(window, cx);
        }
    }

    /// Reconnect from the card: the same database, afresh.
    fn connect_afresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.link {
            Link::Open { connection, .. } => {
                // The new connection's own copy of the name.
                let database: Box<str> = connection.database().into();
                self.change_database(&database, super::Login::AsOpen, window, cx);
            }
            Link::Offline { .. } => self.reconnect(cx),
            Link::Connecting { .. } => {}
        }
    }
}

/// The other windows open, each holding its own connection.
fn card_others(others: &[SharedString], palette: &Palette) -> Div {
    let line = match others.len() {
        0 => "No other window is open.".to_owned(),
        n => format!(
            "{} open: {}",
            units::count(
                u64::try_from(n).unwrap_or(u64::MAX),
                "other window",
                "other windows"
            ),
            others.join(", ")
        ),
    };
    div()
        .flex()
        .items_center()
        .gap(px(S2))
        .px(px(S4))
        .py(px(S2))
        .body()
        .child(div().flex_1().min_w_0().truncate().child(line))
        .when(!others.is_empty(), |d| {
            d.child(
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child("Window menu"),
            )
            .child(keys_chip("⌘`", palette, false))
        })
}

/// How long a connection has been open, said roughly: "under a minute",
/// "14 min", "2 h 5 min".
fn for_how_long(secs: u64) -> String {
    match (secs / 3_600, (secs % 3_600) / 60) {
        (0, 0) => "under a minute".to_owned(),
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// A time of day on this Mac's clock, `offset` seconds ahead of UTC:
/// "14:02".
pub(super) fn clock(at: SystemTime, offset: i64) -> Option<String> {
    let utc = i64::try_from(at.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs()).ok()?;
    let day = (utc + offset).rem_euclid(86_400);
    Some(format!("{:02}:{:02}", day / 3_600, (day % 3_600) / 60))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use super::{clock, for_how_long};

    #[test]
    fn how_long_it_has_been_open_is_said_roughly() {
        assert_eq!(for_how_long(42), "under a minute");
        assert_eq!(for_how_long(14 * 60 + 9), "14 min");
        assert_eq!(for_how_long(2 * 3_600), "2 h");
        assert_eq!(for_how_long(2 * 3_600 + 5 * 60), "2 h 5 min");
    }

    #[test]
    fn a_drop_is_said_on_this_macs_clock() {
        let at = SystemTime::UNIX_EPOCH + Duration::from_mins(3 * 1_440 + 13 * 60 + 2);
        assert_eq!(clock(at, 3_600).as_deref(), Some("14:02"));
        // West of UTC, before midnight there.
        assert_eq!(clock(at, -14 * 3_600).as_deref(), Some("23:02"));
    }
}
