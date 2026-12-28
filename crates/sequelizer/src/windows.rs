//! The app's windows (`frame`). Each holds one database connection
//! completely, as an IDE's window holds one project; a window holding none
//! is Connections, where they are made and kept. Going to another
//! connection happens in the window it was asked from, which keeps what it
//! holds until the new server answers; one that already has a window is
//! brought forward instead. Another window opens only when it is asked for
//! (the person decided, 2026-12-28). Settings and Connections come over
//! the window in front.
//!
//! The windows' handles are app state, changed only from the UI thread
//! through `cx.update_global`; each drops out when GPUI says it closed.

use std::future::Future;
use std::sync::Arc;

use gpui::{
    App, AppContext, BorrowAppContext as _, Bounds, Context, Entity, Pixels, Size, TitlebarOptions,
    Window, WindowBounds, WindowHandle, WindowKind, WindowOptions, point, px, size,
};
use sequelizer_engine::way::Way;
use sequelizer_store::{PasswordFrom, SavedConnection};

use crate::connect::Ask;
use crate::db::{Connection, Credentials, Target};
use crate::frame::Frame;
use crate::io::Io;
use crate::local::Local;
use crate::settings::{Page, Settings};
use crate::shell::{Pending, Shell};

/// How a work window gets its connection.
pub enum Opening {
    /// Connect when the window opens.
    Connect {
        /// Boxed, with the secrets' sources: they make it the enum's large
        /// variant.
        target: Box<Target>,
        credentials: Box<Credentials>,
        label: Box<str>,
        saved: Option<SavedConnection>,
    },
    /// Already connected, then saved, from the form. The window opens on
    /// the database's own page; `new` unless an edit was saved, when it
    /// says what it was saved as.
    Open {
        saved: SavedConnection,
        connection: Box<Connection>,
        new: bool,
    },
    /// Without connecting, for what is saved there: its server doesn't
    /// answer. The window says so, and connects once it is told to.
    Offline { saved: SavedConnection },
}

/// What a saved connection's window shows once it is open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Then {
    /// As it was left.
    #[default]
    AsLeft,
    /// This statement in a new tab, unrun. Carried from the environment
    /// `from`, its tab says so, and on a protected environment its first
    /// run waits for the database's name.
    Write {
        sql: Box<str>,
        from: Option<Box<str>>,
    },
    /// A table or a question another window asked to see here.
    See(Pending),
}

impl Then {
    fn show(self, shell: &InWindow<Shell>, cx: &mut App) {
        let shown = shell.update(cx, |shell, window, cx| match self {
            Self::AsLeft => {}
            Self::Write { sql, from } => match from {
                Some(from) => shell.carry_in(&sql, from, window, cx),
                None => shell.new_tab(&sql, window, cx),
            },
            Self::See(what) => shell.open_when_connected(what, cx),
        });
        // A window closed meanwhile has nothing to show.
        shown.ok();
    }
}

impl Opening {
    /// Where it goes, for the window to keep: only one that isn't saved,
    /// as a saved connection says so itself.
    pub fn unsaved(&self) -> Option<Target> {
        match self {
            Self::Connect {
                target,
                saved: None,
                ..
            } => Some(Target::clone(target)),
            Self::Connect { .. } | Self::Open { .. } | Self::Offline { .. } => None,
        }
    }

    pub const fn saved_id(&self) -> Option<i64> {
        match self {
            Self::Connect { saved, .. } => match saved {
                Some(saved) => Some(saved.id),
                None => None,
            },
            Self::Open { saved, .. } | Self::Offline { saved } => Some(saved.id),
        }
    }
}

/// The app's windows, while they are open.
pub struct Windows {
    frames: Vec<WindowHandle<Frame>>,
    /// The windows are being asked whether the app may quit.
    quitting: bool,
    /// Every one agreed, or had nothing to lose: it is on its way.
    agreed: bool,
}

impl gpui::Global for Windows {}

/// The window's size at first, and the least it can shrink to before the
/// rail, list, editor and results no longer fit.
const WINDOW: (f32, f32) = (1440., 900.);
const WINDOW_MIN: (f32, f32) = (900., 560.);
/// How far another window is from the one in front.
const CASCADE: f32 = 28.;
/// How long going to another connection leaves what the window shows in
/// place: most servers answer sooner, and the change is one frame.
pub const PATIENCE: std::time::Duration = std::time::Duration::from_millis(300);

fn options(
    title: &str,
    (width, height): (f32, f32),
    min: (f32, f32),
    beside: Option<Bounds<Pixels>>,
    cx: &App,
) -> WindowOptions {
    let bounds = beside.unwrap_or_else(|| Bounds::centered(None, size(px(width), px(height)), cx));
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            // The title is the system's (the Window menu, Mission Control);
            // the bar itself is drawn by the view.
            title: Some(title.to_owned().into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(12.0), px(12.0))),
        }),
        window_min_size: Some(Size {
            width: px(min.0),
            height: px(min.1),
        }),
        // Shown, but not given the keyboard, when in the background. A
        // window behind others counts as covered and is not drawn, so it
        // floats above them as a panel that never takes the keyboard.
        focus: !in_background(),
        kind: if in_background() {
            WindowKind::PopUp
        } else {
            WindowKind::Normal
        },
        ..WindowOptions::default()
    }
}

/// `SEQUELIZER_DEV_BACKGROUND=1`: open windows behind whatever the person
/// is using, without taking the keyboard, for screenshots taken while
/// they work. For development, never in normal use.
pub fn in_background() -> bool {
    crate::switches::var_os("SEQUELIZER_DEV_BACKGROUND").is_some()
}

/// Starts keeping track of the windows. The app quits when the last one
/// closes.
pub fn start(cx: &mut App) {
    cx.set_global(Windows {
        frames: Vec::new(),
        quitting: false,
        agreed: false,
    });
    cx.on_should_quit(may_quit);
    cx.on_window_closed(|cx, _| {
        let open = cx.windows();
        cx.update_global::<Windows, _>(|windows, _| {
            windows
                .frames
                .retain(|f| open.iter().any(|w| w.window_id() == f.window_id()));
        });
        if open.is_empty() {
            cx.quit();
        } else {
            tell_homes(cx);
            refresh_menus(cx);
        }
    })
    .detach();
}

/// ⌘Q: each window that would lose something is brought forward and asked;
/// the app quits once every one agrees, and stays where one doesn't.
pub fn quit(cx: &mut App) {
    leave(cx, |cx| cx.quit());
}

/// Whoever was to quit once every window agreed didn't, after all.
pub fn stay(cx: &mut App) {
    cx.update_global::<Windows, _>(|windows, _| {
        windows.quitting = false;
        windows.agreed = false;
    });
}

/// Asks every window as ⌘Q does, then does `then`, which quits.
pub fn leave(cx: &mut App, then: impl FnOnce(&mut App) + 'static) {
    let already =
        cx.update_global::<Windows, _>(|windows, _| std::mem::replace(&mut windows.quitting, true));
    if already {
        return;
    }
    // Once the key that asked is over: until then the window is in use.
    cx.spawn(async move |cx| {
        let open = cx.update(|cx| frames(cx));
        for frame in open {
            // One closed meanwhile has nothing left to lose.
            let asked = frame.update(cx, |frame, window, cx| {
                let agrees = frame.ask_to_quit(window, cx);
                if agrees.is_some() {
                    window.activate_window();
                }
                agrees
            });
            if let Ok(Some(agrees)) = asked
                && !agrees.await
            {
                cx.update(|cx| {
                    cx.update_global::<Windows, _>(|windows, _| windows.quitting = false);
                });
                return;
            }
        }
        cx.update(|cx| {
            cx.update_global::<Windows, _>(|windows, _| windows.agreed = true);
            then(cx);
        });
    })
    .detach();
}

/// The system is about to quit the app: from the Dock, at logout, or as
/// [`quit`] ends. Where something would be lost it stays, and asks as ⌘Q
/// does; a logout stopped that way is asked for again by the person.
pub fn may_quit(cx: &mut App) -> bool {
    let loses = !cx.global::<Windows>().agreed
        && frames(cx).iter().any(|frame| {
            // A window that can't be read is closing.
            frame.read_with(cx, Frame::would_lose).unwrap_or(false)
        });
    if loses {
        quit(cx);
    }
    !loses
}

/// ⇧⌘W where no workspace answers it: over Settings, or on Connections.
pub fn close_front(cx: &mut App) {
    // Once the key that asked is over: until then the window is in use.
    cx.defer(|cx| {
        let front = cx.active_window().and_then(|w| w.downcast::<Frame>());
        let Some(front) = front else {
            return;
        };
        front
            .update(cx, |frame, window, cx| {
                if frame.may_close(window, cx) {
                    window.remove_window();
                }
            })
            // It closed meanwhile.
            .ok();
    });
}

/// A page's view in a window, to act on later.
pub struct InWindow<V> {
    frame: WindowHandle<Frame>,
    pub view: Entity<V>,
}

impl<V: 'static> InWindow<V> {
    /// Acts on the view with its window; fails once the window closed.
    pub fn update<C: AppContext, R>(
        &self,
        cx: &mut C,
        act: impl FnOnce(&mut V, &mut Window, &mut Context<V>) -> R,
    ) -> anyhow::Result<R> {
        self.frame.update(cx, |_, window, cx| {
            self.view.update(cx, |view, cx| act(view, window, cx))
        })
    }
}

/// The windows open now.
fn frames(cx: &App) -> Vec<WindowHandle<Frame>> {
    let open = cx.windows();
    cx.try_global::<Windows>()
        .into_iter()
        .flat_map(|windows| &windows.frames)
        .copied()
        .filter(|f| open.iter().any(|w| w.window_id() == f.window_id()))
        .collect()
}

/// How many windows are open.
pub fn count(cx: &App) -> usize {
    frames(cx).len()
}

/// The first open window `which` picks.
fn find(cx: &App, which: impl Fn(&Frame, &App) -> bool) -> Option<WindowHandle<Frame>> {
    frames(cx)
        .into_iter()
        .find(|f| f.read(cx).is_ok_and(|frame| which(frame, cx)))
}

/// A new window, Home until it is given a connection. GPUI's
/// `open_window` waits a run-loop turn (about 25 ms at start);
/// `open_window_sync` is made public for this by `vendor/PATCHES.md`. A
/// window that could not open is reported and gives `None`.
fn new_frame(cx: &mut App) -> Option<WindowHandle<Frame>> {
    // Beside the one in front, never exactly over it, where it would look
    // as if nothing opened.
    let beside = cx.active_window().and_then(|front| {
        let bounds = front.update(cx, |_, window, _| window.window_bounds());
        match bounds {
            Ok(WindowBounds::Windowed(front)) => Some(Bounds::new(
                front.origin + point(px(CASCADE), px(CASCADE)),
                front.size,
            )),
            // Filling the screen, or closing.
            _ => None,
        }
    });
    let opened = cx.open_window_sync(
        options("Sequelizer", WINDOW, WINDOW_MIN, beside, cx),
        |window, cx| {
            time_first_frame(window, cx);
            cx.new(|cx| Frame::new(window, cx))
        },
    );
    match opened {
        Ok(handle) => {
            cx.update_global::<Windows, _>(|windows, _| windows.frames.push(handle));
            refresh_menus(cx);
            Some(handle)
        }
        Err(error) => {
            report(&error);
            None
        }
    }
}

/// The window in front, if it is one of ours; else the one opened last,
/// as when the app itself isn't in front; else a new one.
fn front(cx: &mut App) -> Option<WindowHandle<Frame>> {
    let front = cx.active_window().and_then(|w| w.downcast::<Frame>());
    front
        .filter(|f| frames(cx).contains(f))
        .or_else(|| frames(cx).last().copied())
        .or_else(|| new_frame(cx))
}

/// New Window (⇧⌘N): Connections, in a window of its own.
pub fn new_window(cx: &mut App) {
    cx.defer(|cx| {
        if let Some(handle) = new_frame(cx) {
            in_frame(handle, cx, |frame, window, cx| {
                frame.show_home(Ask::List, window, cx);
            });
        }
    });
}

/// Acts on `handle`'s frame and brings its window forward. `None` when the
/// window closed as it was asked for.
fn in_frame<R>(
    handle: WindowHandle<Frame>,
    cx: &mut App,
    act: impl FnOnce(&mut Frame, &mut Window, &mut Context<Frame>) -> R,
) -> Option<R> {
    handle
        .update(cx, |frame, window, cx| {
            let done = act(frame, window, cx);
            if !in_background() {
                window.activate_window();
            }
            done
        })
        // A window closing as it is asked for: nothing to show it in.
        .ok()
}

/// The Window menu, made again from the windows open now: each by what
/// it holds, the one in front ticked. Called as windows open, close, come
/// forward or are named again.
pub fn refresh_menus(cx: &mut App) {
    let front = cx.active_window().map(|w| w.window_id());
    let listed: Vec<crate::Listed> = frames(cx)
        .into_iter()
        .filter_map(|f| {
            let frame = f.read(cx).ok()?;
            let (title, lake) = (frame.holds(cx), frame.on_lake(cx));
            Some(crate::Listed {
                id: f.window_id().as_u64(),
                title,
                front: front == Some(f.window_id()),
                lake,
            })
        })
        .collect();
    let update = crate::update::menu_name(cx);
    cx.set_menus(crate::menus(&listed, crate::ai_switch::in_app(cx), update));
}

/// The saved connections that have a window open.
pub fn open_ids(cx: &App) -> Vec<i64> {
    frames(cx)
        .into_iter()
        .filter_map(|f| f.read(cx).ok().and_then(Frame::saved))
        .collect()
}

/// Every window's tabs written now: the app is quitting.
pub fn keep_tabs(cx: &App) {
    for frame in frames(cx) {
        if let Some(shell) = frame.read(cx).ok().and_then(Frame::shell) {
            shell.read(cx).keep_tabs(cx);
        }
    }
}

/// The connection `saved`'s window holds, when that window is open and
/// connected: another place's reads go through it.
pub fn connection_of(saved: i64, cx: &App) -> Option<Connection> {
    let handle = find(cx, |frame, _| frame.saved() == Some(saved))?;
    handle.read(cx).ok()?.connection(cx)
}

/// What every other open window holds, in the order they opened: all but
/// the one holding the workspace `this`.
pub fn others(this: gpui::EntityId, cx: &App) -> Vec<gpui::SharedString> {
    frames(cx)
        .into_iter()
        .filter_map(|f| f.read(cx).ok())
        .filter(|frame| frame.workspace() != Some(this))
        .map(|frame| frame.holds(cx))
        .collect()
}

/// Brings the window the Window menu named forward.
pub fn bring(id: u64, cx: &mut App) {
    cx.defer(move |cx| {
        if let Some(handle) = frames(cx)
            .into_iter()
            .find(|f| f.window_id().as_u64() == id)
        {
            in_frame(handle, cx, |_, _, _| ());
        }
    });
}

/// Every window's workspace, with its window's id.
pub fn workspaces(cx: &App) -> Vec<(u64, Entity<Shell>)> {
    frames(cx)
        .into_iter()
        .filter_map(|f| {
            let shell = f.read(cx).ok()?.workspace_view()?;
            // A handle on the workspace, for reading its tabs.
            Some((f.window_id().as_u64(), Entity::clone(shell)))
        })
        .collect()
}

/// Brings the window `id` forward with its tab numbered `number` shown.
pub fn show_tab(id: u64, number: u32, cx: &mut App) {
    if let Some(handle) = frames(cx)
        .into_iter()
        .find(|f| f.window_id().as_u64() == id)
    {
        in_frame(handle, cx, |frame, window, cx| {
            frame.show_tab(number, window, cx);
        });
    }
}

/// Cycle Through Windows: the next window forward, in the order they
/// opened.
pub fn cycle(cx: &mut App) {
    cx.defer(|cx| {
        let all = frames(cx);
        let front = cx.active_window().map(|w| w.window_id());
        let next = match all.iter().position(|f| Some(f.window_id()) == front) {
            Some(at) => all.get((at + 1) % all.len()),
            None => all.first(),
        };
        if let Some(&next) = next {
            in_frame(next, cx, |_, _, _| ());
        }
    });
}

/// Every Home window marks the saved connections that have a window.
pub fn tell_homes(cx: &mut App) {
    let all = frames(cx);
    let open: Vec<i64> = all
        .iter()
        .filter_map(|f| f.read(cx).ok().and_then(Frame::saved))
        .collect();
    for handle in all {
        let open = open.clone(); // Each Home window keeps its own list.
        handle
            .update(cx, |frame, _, cx| frame.set_open(open, cx))
            // Closing meanwhile: nothing to mark.
            .ok();
    }
}

/// A saved connection or an environment changed (renamed, moved, made
/// protected): every window reads what it shows of them again.
pub fn saved_changed(cx: &mut App) {
    for handle in frames(cx) {
        handle
            .update(cx, |frame, window, cx| frame.reread(window, cx))
            // Closing meanwhile: nothing to read for.
            .ok();
    }
}

/// A dashboard was kept in window `own`: the others read theirs again.
pub fn dashboards_kept(own: gpui::WindowId, cx: &mut App) {
    for handle in frames(cx).into_iter().filter(|h| h.window_id() != own) {
        handle
            .update(cx, |frame, _, cx| frame.read_dashboards(cx))
            // Closing meanwhile: nothing to read for.
            .ok();
    }
}

/// When the app started, kept while the start-up baseline times the first
/// window (`SEQUELIZER_BENCH_START`).
pub struct Bench(pub std::time::Instant);

impl gpui::Global for Bench {}

/// The baseline's first window: reports when its first frame starts, then
/// quits. Asked for as it is built, before any frame is drawn.
fn time_first_frame(window: &Window, cx: &mut App) {
    if !cx.has_global::<Bench>() {
        return;
    }
    let Bench(launched) = cx.remove_global::<Bench>();
    window.on_next_frame(move |_, cx| {
        let report = format!(
            "start: first frame {} ms after launch\n",
            launched.elapsed().as_millis()
        );
        std::io::Write::write_all(&mut std::io::stdout(), report.as_bytes()).ok();
        cx.quit();
    });
}

/// Settings… (⌘,), over the window in front, on `page`.
///
/// This and everything else here that a press or a key may ask for waits
/// until that press is over: a window in the middle of one can't be
/// changed from outside, and the request would be lost without a word.
pub fn show_settings(page: Page, cx: &mut App) {
    cx.defer(move |cx| {
        settings_at(page, cx);
    });
}

/// Settings over the window in front, on `page`, to act on. At once: not
/// from inside a press (see [`show_settings`]).
pub fn settings_at(page: Page, cx: &mut App) -> Option<InWindow<Settings>> {
    let frame = front(cx)?;
    in_frame(frame, cx, |frame, window, cx| {
        frame.show_settings(page, window, cx)
    })
    .map(|view| InWindow { frame, view })
}

/// Connections over the window in front, asked to show `ask`.
pub fn show_launcher(ask: Ask, cx: &mut App) {
    cx.defer(move |cx| launch(ask, cx));
}

/// [`show_launcher`] at once: as the app starts, when no window is in the
/// middle of anything and what follows needs one to be there.
pub fn launch(ask: Ask, cx: &mut App) {
    if let Some(handle) = front(cx) {
        in_frame(handle, cx, |frame, window, cx| {
            frame.show_home(ask, window, cx);
        });
    }
}

/// The workspace for `opening`: the window its saved connection already
/// has, brought forward; else the window `at` it was opened from, which
/// lets go of what it held; else a window of its own.
pub fn open_work(
    opening: Opening,
    at: Option<WindowHandle<Frame>>,
    cx: &mut App,
) -> Option<InWindow<Shell>> {
    let saved = opening.saved_id();
    let existing = saved.and_then(|id| find(cx, |frame, _| frame.saved() == Some(id)));
    let frame = match existing.or(at) {
        Some(frame) => frame,
        None => new_frame(cx)?,
    };
    let act = |frame: &mut Frame, window: &mut Window, cx: &mut Context<Frame>| {
        frame.open_work(opening, window, cx)
    };
    let view = if at == Some(frame) {
        // It is where the person asked, a while ago by now: whatever they
        // have gone to meanwhile stays in front.
        frame.update(cx, act).ok()?
    } else {
        in_frame(frame, cx, act)?
    };
    Some(InWindow { frame, view })
}

/// [`open_work`], from the window `at`, with `then` shown in it. Where that
/// would lose something the window holds, it asks first, and stays as it is
/// if the person does.
pub fn open_from(at: Option<WindowHandle<Frame>>, opening: Opening, then: Then, cx: &mut App) {
    let id = opening.saved_id();
    let has_window = id.is_some_and(|id| find(cx, |frame, _| frame.saved() == Some(id)).is_some());
    let asked = at.filter(|_| !has_window).and_then(|at| {
        // A window closing meanwhile has nothing to lose.
        at.update(cx, |frame, window, cx| frame.ask_to_switch(window, cx))
            .ok()?
            .map(|agrees| (at, agrees))
    });
    let Some((frame, agrees)) = asked else {
        open_now(at, opening, then, cx);
        return;
    };
    cx.spawn(async move |cx| {
        let goes = agrees.await;
        cx.update(|cx| {
            if goes {
                open_now(at, opening, then, cx);
            } else {
                in_frame(frame, cx, Frame::show_work);
            }
        });
    })
    .detach();
}

fn open_now(at: Option<WindowHandle<Frame>>, opening: Opening, then: Then, cx: &mut App) {
    if let Some(shell) = open_work(opening, at, cx) {
        then.show(&shell, cx);
    }
}

/// Which window a connection opens in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// The one it is asked from.
    Here,
    /// Another, as the person asked.
    New,
}

impl Place {
    /// ⌘ held as something is pressed asks for another window.
    pub fn pressed(event: &gpui::ClickEvent) -> Self {
        if event.modifiers().platform {
            Self::New
        } else {
            Self::Here
        }
    }
}

/// Opens saved connection `id` with `then` shown: its window brought
/// forward if it has one. Else it is connected to from the window `place`
/// says, which holds it only once the server answers, and says why in
/// plain words if it doesn't.
pub fn open_saved(id: i64, then: Then, place: Place, cx: &mut App) {
    if let Some(frame) = find(cx, |frame, _| frame.saved() == Some(id)) {
        let view = in_frame(frame, cx, Frame::show_work);
        if let Some(view) = view.flatten() {
            then.show(&InWindow { frame, view }, cx);
        }
        return;
    }
    let handle = match place {
        Place::Here => front(cx),
        Place::New => new_frame(cx),
    };
    if let Some(handle) = handle {
        in_frame(handle, cx, |frame, window, cx| {
            frame.go_to(id, then, window, cx);
        });
    }
}

/// Where a saved connection is, owned for the IO thread. The trusted keys
/// come separately: see [`prepared`].
pub fn target_of(saved: &SavedConnection) -> Target {
    // Copied: the target travels to the IO thread on its own.
    Target {
        server: saved.engine,
        host: saved.host.clone(),
        port: saved.port,
        user: saved.user.clone(),
        database: saved.database.clone(),
        tls: saved.tls.into(),
        way: saved.way.clone(),
        helpers: None,
        trusted_hosts: Box::default(),
        lake: saved.lake.as_ref().map(|lake| Arc::new(lake.into())),
        keys: saved.keys.clone().map(Arc::new),
        login: match &saved.password {
            PasswordFrom::Cloud(login) => Some(Arc::new(login.clone())),
            PasswordFrom::System | PasswordFrom::Ask => None,
        },
        file: saved.file.clone().map(|path| crate::db::FileTarget {
            engine: saved.engine,
            path,
            make: false,
        }),
        tls_files: crate::db::TlsCopies {
            saved: Some(saved.id),
            ..crate::db::TlsCopies::default()
        },
    }
}

/// Where `saved` is, for a line of its own: its server, or its file.
pub fn place_of(saved: &SavedConnection) -> String {
    match saved.path() {
        Some(path) => path.to_owned(),
        None => sequelizer_engine::address::place(saved.engine, &saved.host, saved.port),
    }
}

/// `target` ready to connect: with the host keys the person trusted for
/// its bastion and, for a saved connection, the TLS files kept for it,
/// both read from the store just before connecting (so a key trusted a
/// moment ago counts, and listing connections never loads certificates),
/// and with the helper programs that run already.
pub fn prepared(target: Target, cx: &App) -> impl Future<Output = Target> + use<> {
    let helped = target
        .way
        .as_ref()
        .is_some_and(|way| way.helper().is_some());
    let target = Target {
        // Copied: a way to ask, held by whoever connects.
        helpers: helped.then(|| cx.global::<Io>().helpers().clone()),
        ..target
    };
    // The bastion's address and the connection's id, copied for the
    // store's thread.
    let route = target.way.as_ref().and_then(Way::bastion).cloned();
    let saved = target.tls_files.saved;
    let asking = (route.is_some() || saved.is_some()).then(|| {
        cx.global::<Local>().ask(move |store| {
            let mut trusted = Vec::new();
            for (host, port) in route.iter().flat_map(sequelizer_engine::Route::servers) {
                trusted.extend(store.trusted_host_keys(host, port)?);
            }
            let files = match saved {
                Some(id) => Some(store.tls_files(id)?),
                None => None,
            };
            Ok::<_, sequelizer_store::Error>((trusted, files))
        })
    });
    async move {
        let read = match asking {
            Some(asking) => asking.await,
            None => None,
        };
        match read {
            Some(Ok((trusted, files))) => Target {
                trusted_hosts: trusted.into_boxed_slice(),
                tls_files: match (files, saved) {
                    (Some(files), Some(id)) => crate::db::TlsCopies::of(id, &files),
                    _ => target.tls_files,
                },
                ..target
            },
            // A store that can't be read trusts no bastion,
            // and has no CA file to offer: verify-full then checks against
            // the system's roots, and fails rather than trusting less.
            _ => target,
        }
    }
}

/// A window that could not open: said on stderr, the only place left.
pub fn report(error: &anyhow::Error) {
    let note = format!("Sequelizer could not open a window: {error:#}\n");
    std::io::Write::write_all(&mut std::io::stderr(), note.as_bytes()).ok();
}
