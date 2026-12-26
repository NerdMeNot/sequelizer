//! Monitor: the server as it is now. Who is connected and what they do,
//! who waits on whom, and how far behind its copies are. This view holds
//! the section's whole state. It reads the server's statistics every ten
//! seconds, only while it is drawn, through a session of its own that is
//! let go a minute after the person looks away. It changes nothing: the
//! SQL that ends a session opens in Query, for the person to run.

mod dev;
mod limited;
mod list;
mod now;
mod replicas;
mod sessions;
pub(super) mod window;

use std::time::Duration;

use gpui::{
    AnyElement, App, AsyncApp, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    KeyBinding, ParentElement, Render, SharedString, Styled, Task, WeakEntity, Window, actions,
    div, prelude::*, px, rgb,
};
use sequelizer_engine::Dialect;
use sequelizer_engine::monitor::{Now, Which};
use sequelizer_engine::sessions::Session;

pub(super) use self::now::figure_card;
use self::replicas::Track;
use super::assistant::Place;
use super::optimise::Optimise;
use super::questions::reader::{self, Reader};
use crate::ai_switch;
use crate::local::Local;
use crate::theme;
use crate::theme::size::{LIST, TOOLBAR};
use crate::theme::ty::Type as _;
use crate::ui::Button;

actions!(monitor, [Close]);

const CONTEXT: &str = "Monitor";
const EVERY: Duration = Duration::from_secs(10);
/// The rounds nobody looked before the session is let go: a minute.
const UNSEEN: u32 = 6;
/// How long a session told to end is given before it is looked for.
const SOON: Duration = Duration::from_millis(300);
/// How long it is said that a wait is over, in seconds.
const TOLD: i64 = 600;

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Close, Some(CONTEXT))]);
}

/// What the window does for Monitor.
pub(in crate::shell) enum MonitorEvent {
    /// The SQL that ends a session, in a query tab, for the person to run.
    End(Ending),
    /// A new conversation, with this typed in its box.
    Ask(String),
    /// Optimise, which has what is slow.
    Optimise,
    /// The server was read.
    Read,
}

/// A session somebody may want ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::shell) struct Ending {
    pub pid: i32,
    /// It has a transaction open, which ending it undoes.
    pub open: bool,
    /// How many wait on it.
    pub waiting: usize,
}

/// Which page is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Page {
    #[default]
    Now,
    Sessions,
    Replicas,
}

/// Whether it goes on reading while it is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Going {
    On,
    Paused,
}

/// How the last wait ended.
struct Over {
    pid: i32,
    /// The session is gone; otherwise it only let go.
    gone: bool,
    /// On the server's clock.
    at: i64,
}

pub(in crate::shell) struct Monitor {
    focus: FocusHandle,
    reader: Entity<Reader>,
    optimise: Entity<Optimise>,
    place: Option<Place>,
    /// This Mac's offset from UTC, for the clock.
    offset: i64,
    list_open: bool,
    /// Room over the page for the window's bar, which says where it was
    /// opened from: set as the window is drawn.
    room: f32,
    page: Page,
    which: Which,
    picked: Option<i32>,
    /// What this login can't see is explained.
    explaining: bool,
    going: Going,
    /// The newest read, and why the one after it failed.
    now: Option<Box<Now>>,
    failed: Option<SharedString>,
    /// Whoever others waited on, as of the newest read, and how the wait
    /// before ended.
    held_by: Option<i32>,
    over: Option<Over>,
    /// How far behind each copy was, for the last hour.
    tracks: Vec<Track>,
    /// Drawn since the last round.
    drawn: bool,
    live: Option<Task<()>>,
    /// The one read after a session was told to end.
    after: Option<Task<()>>,
    /// `SEQUELIZER_DEV_MONITOR`'s steps still to take, the next last.
    dev: Vec<String>,
}

impl EventEmitter<MonitorEvent> for Monitor {}

impl Focusable for Monitor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

impl Monitor {
    /// Whether there is something to show yet.
    pub(super) const fn is_read(&self) -> bool {
        self.place.is_none() || self.now.is_some()
    }

    pub(super) fn new(optimise: Entity<Optimise>, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            // Its own: a question that takes a minute mustn't hide what
            // the server is doing meanwhile.
            reader: reader::reader(cx),
            optimise,
            place: None,
            offset: 0,
            list_open: true,
            room: 0.,
            page: Page::default(),
            which: Which::default(),
            picked: None,
            explaining: false,
            going: Going::On,
            now: None,
            failed: None,
            held_by: None,
            over: None,
            tracks: Vec::new(),
            drawn: false,
            live: None,
            after: None,
            dev: dev::steps(),
        }
    }

    /// Whose SQL the server speaks.
    fn dialect(&self) -> Dialect {
        self.place.as_ref().map_or(Dialect::Postgres, |place| {
            place.connection.capabilities().dialect
        })
    }

    // ---- What the window tells it ----

    /// The window is on this connection: what was read on another goes.
    pub(super) fn set_place(&mut self, place: Place, cx: &mut Context<Self>) {
        // A handle on the connection's queue, and the reader's own copy of
        // where it goes.
        let (like, saved) = (place.connection.clone(), place.saved.clone());
        self.reader
            .update(cx, |reader, _| reader.set_like(like, saved));
        self.place = Some(place);
        self.now = None;
        self.failed = None;
        self.held_by = None;
        self.over = None;
        self.picked = None;
        self.tracks.clear();
        self.live = None;
        self.after = None;
        let asking = cx
            .global::<Local>()
            .ask(|store| store.local_offset().unwrap_or(0));
        cx.spawn(async move |view, cx| {
            let offset = asking.await.unwrap_or(0);
            view.update(cx, |view, cx| {
                view.offset = offset;
                cx.notify();
            })
            // The window closed meanwhile.
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Leaves room over the page for the window's bar, or takes it back.
    pub(super) const fn leave_room(&mut self, barred: bool) {
        self.room = if barred { TOOLBAR } else { 0. };
    }

    /// ⌘B hides or shows the list beside the rail.
    pub(super) fn set_list(&mut self, open: bool, cx: &mut Context<Self>) {
        self.list_open = open;
        cx.notify();
    }

    fn ai_on(&self, cx: &App) -> bool {
        let saved = self.place.as_ref().and_then(|place| place.saved.as_ref());
        ai_switch::on(saved.map(|saved| saved.id), cx)
    }

    // ---- Reading ----

    /// Reads at once, and every ten seconds from here.
    pub(super) fn look(&mut self, cx: &Context<Self>) {
        self.drawn = true;
        self.live = Some(cx.spawn(async move |view, cx| {
            let mut unseen = 0;
            while unseen < UNSEEN {
                let looked = view.update(cx, |view, _| {
                    std::mem::take(&mut view.drawn) && !view.paused()
                });
                match looked {
                    Ok(true) => {
                        unseen = 0;
                        let Ok(reader) = view.read_with(cx, |view, _| view.reader.downgrade())
                        else {
                            return;
                        };
                        let read = read(&reader, cx).await;
                        if view.update(cx, |view, cx| view.take(read, cx)).is_err() {
                            return;
                        }
                    }
                    Ok(false) => unseen += 1,
                    // The window closed.
                    Err(_) => return,
                }
                cx.background_executor().timer(EVERY).await;
            }
            view.update(cx, |view, cx| {
                view.live = None;
                view.reader.update(cx, |reader, _| reader.close());
            })
            // The window closed meanwhile.
            .ok();
        }));
    }

    /// Opened: read now, unless it was paused.
    pub(super) fn look_again(&mut self, cx: &Context<Self>) {
        if !self.paused() && self.place.is_some() {
            self.look(cx);
        }
    }

    /// The SQL from here ran: reads once, wherever the person is, to tell
    /// what came of it.
    pub(super) fn look_after(&mut self, cx: &mut Context<Self>) {
        // Ending is asked of the session, which then takes a moment.
        self.read_once(Some(SOON), |_, _| {}, cx);
    }

    /// Reads once and asks what is slow, with what was seen: for the
    /// person to send or change.
    pub(super) fn say_slow(&mut self, cx: &mut Context<Self>) {
        self.read_once(
            None,
            |view, cx| {
                let seen = view.now.as_deref().filter(|_| view.failed.is_none());
                let asked = seen.map_or_else(|| now::SLOW.to_owned(), now::slow);
                cx.emit(MonitorEvent::Ask(asked));
            },
            cx,
        );
    }

    /// Reads once, wherever the person is, and lets go of the session
    /// again if nothing keeps it.
    fn read_once(
        &mut self,
        wait: Option<Duration>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.after = Some(cx.spawn(async move |view, cx| {
            if let Some(wait) = wait {
                cx.background_executor().timer(wait).await;
            }
            let Ok(reader) = view.read_with(cx, |view, _| view.reader.downgrade()) else {
                return;
            };
            let read = read(&reader, cx).await;
            view.update(cx, |view, cx| {
                view.after = None;
                view.take(read, cx);
                if view.live.is_none() {
                    view.reader.update(cx, |reader, _| reader.close());
                }
                then(view, cx);
            })
            // The window closed meanwhile.
            .ok();
        }));
        cx.notify();
    }

    /// Whether what came of it isn't known yet.
    pub(super) const fn looks_after(&self) -> bool {
        self.after.is_some()
    }

    /// Whether it is being read, for tests.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) const fn is_live(&self) -> bool {
        self.live.is_some()
    }

    /// Being drawn is what keeps it read.
    fn keep_live(&mut self, cx: &Context<Self>) {
        self.drawn = true;
        if self.live.is_none() && !self.paused() && self.place.is_some() {
            self.look(cx);
        }
    }

    fn take(&mut self, read: Result<Now, SharedString>, cx: &mut Context<Self>) {
        match read {
            Ok(now) => {
                self.failed = None;
                self.follow(&now);
                Track::follow(&mut self.tracks, &now);
                self.now = Some(Box::new(now));
                cx.emit(MonitorEvent::Read);
            }
            Err(why) => self.failed = Some(why),
        }
        cx.notify();
    }

    /// Whether the wait there was is over, and how.
    fn follow(&mut self, now: &Now) {
        let head = now.stuck().first().map(|chain| chain.head);
        if let (Some(pid), None) = (self.held_by, head) {
            // A session past the list's end can't be told from one gone.
            let gone = !now.activity.more && now.activity.session(pid).is_none();
            self.over = Some(Over {
                pid,
                gone,
                at: now.at,
            });
        } else if head.is_some() {
            self.over = None;
        }
        self.held_by = head;
        self.over = self.over.take().filter(|over| now.at - over.at <= TOLD);
    }

    /// The newest read.
    pub(super) fn now(&self) -> Option<&Now> {
        self.now.as_deref()
    }

    const fn paused(&self) -> bool {
        matches!(self.going, Going::Paused)
    }

    fn pause(&mut self, cx: &mut Context<Self>) {
        if self.paused() {
            self.going = Going::On;
            self.look(cx);
        } else {
            self.going = Going::Paused;
        }
        cx.notify();
    }

    // ---- Going about ----

    fn show(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        self.explaining = false;
        cx.notify();
    }

    fn pick(&mut self, pid: i32, cx: &mut Context<Self>) {
        self.picked = (self.picked != Some(pid)).then_some(pid);
        cx.notify();
    }

    fn close(&mut self, _: &Close, _: &mut Window, cx: &mut Context<Self>) {
        if self.explaining {
            self.explaining = false;
        } else {
            self.picked = None;
        }
        cx.notify();
    }

    /// The SQL that ends `pid`, in Query.
    fn end(&self, pid: i32, cx: &mut Context<Self>) {
        let Some(now) = &self.now else {
            return;
        };
        cx.emit(MonitorEvent::End(Ending {
            pid,
            open: now.activity.session(pid).is_none_or(has_open),
            waiting: waiting_on(now, pid),
        }));
    }

    // ---- What every page has ----

    fn pause_button(&self, palette: &theme::Palette, cx: &Context<Self>) -> AnyElement {
        let label = if self.paused() { "Go on" } else { "Pause" };
        Button::new("monitor-pause", label)
            .render(palette)
            .debug_selector(|| "monitor-pause".to_owned())
            .on_click(cx.listener(|view, _, _, cx| view.pause(cx)))
            .into_any_element()
    }

    /// How new what is shown is.
    pub(super) fn how_new(&self) -> String {
        if self.place.is_none() {
            "What the server is doing shows here once it connects.".to_owned()
        } else if self.paused() {
            "Paused: this is how it was when you pressed.".to_owned()
        } else if let Some(why) = &self.failed {
            format!("Couldn\u{2019}t be read just now, and is tried again: {why}")
        } else if self.now.is_none() {
            "Reading the server\u{2026}".to_owned()
        } else {
            "Read every 10 seconds while you look.".to_owned()
        }
    }
}

/// One read, through the section's own session.
async fn read(reader: &WeakEntity<Reader>, cx: &mut AsyncApp) -> Result<Now, SharedString> {
    let connection = Reader::open(reader, cx).await?;
    let now = connection.now().await;
    now.map_err(|error| error.to_string().into())
}

/// Whether a session has a transaction open that ending it would undo.
const fn has_open(session: &Session) -> bool {
    session.transaction_for.is_some()
        || matches!(session.state, sequelizer_engine::sessions::State::Hidden)
}

/// How many sessions wait on `pid`, one behind another counted too.
fn waiting_on(now: &Now, pid: i32) -> usize {
    let chains = now.activity.chains();
    let headed = chains.iter().find(|chain| chain.head == pid);
    headed.map_or_else(
        || {
            let sessions = now.activity.sessions.iter();
            sessions.filter(|s| s.blocked_by.contains(&pid)).count()
        },
        |chain| chain.waiters.len(),
    )
}

/// A statement on one line.
fn one_line(sql: &str) -> String {
    sql.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Render for Monitor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.keep_live(cx);
        self.dev_step(window, cx);
        let palette = theme::palette(cx);
        let page = match self.page {
            Page::Now => self.now_page(palette, cx),
            Page::Sessions => self.sessions_page(palette, cx),
            Page::Replicas => self.replicas_page(palette, cx),
        };
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::close))
            .relative()
            .size_full()
            .flex()
            .body()
            .text_color(rgb(palette.work_text))
            .bg(rgb(palette.page))
            .when(self.list_open, |d| {
                d.child(
                    div()
                        .w(px(LIST))
                        .flex_none()
                        .h_full()
                        .bg(rgb(palette.tree))
                        .border_r_1()
                        .border_color(rgb(palette.line))
                        .child(self.sections(palette, cx)),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .pt(px(self.room))
                    .child(page),
            )
            .children(self.explained(palette, cx))
    }
}
