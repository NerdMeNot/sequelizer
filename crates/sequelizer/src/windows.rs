//! The app's windows (`frame`). Each holds one database connection
//! completely, as an IDE's window holds one project; a window holding none
//! is Home, where connections are made and kept. Opening a saved
//! connection that already has a window brings that window forward;
//! otherwise it gets a window of its own, and a Home window that was only
//! waiting closes. Settings, Keyboard Shortcuts and Licences come over the
//! window in front.
//!
//! The windows' handles are app state, changed only from the UI thread
//! through `cx.update_global`; each drops out when GPUI says it closed.

use std::future::Future;

use gpui::{
    App, AppContext, BorrowAppContext as _, Bounds, Context, Entity, Size, TitlebarOptions, Window,
    WindowBounds, WindowHandle, WindowKind, WindowOptions, point, px, size,
};
use sequelizer_store::SavedConnection;

use crate::connect::Ask;
use crate::db::{Connection, Credentials, Target};
use crate::frame::Frame;
use crate::local::Local;
use crate::settings::{Page, Settings};
use crate::shell::Shell;
use crate::theme::Appearance;

/// How a work window gets its connection.
pub enum Opening {
    /// Connect when the window opens.
    Connect {
        target: Target,
        /// Boxed: two secrets' sources make it the enum's large variant.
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
}

impl Opening {
    pub const fn saved_id(&self) -> Option<i64> {
        match self {
            Self::Connect { saved, .. } => match saved {
                Some(saved) => Some(saved.id),
                None => None,
            },
            Self::Open { saved, .. } => Some(saved.id),
        }
    }
}

/// The app's windows, while they are open, and the look they share.
pub struct Windows {
    frames: Vec<WindowHandle<Frame>>,
    appearance: Appearance,
}

impl gpui::Global for Windows {}

/// The window's size at first, and the least it can shrink to before the
/// rail, list, editor and results no longer fit.
const WINDOW: (f32, f32) = (1440., 900.);
const WINDOW_MIN: (f32, f32) = (900., 560.);

fn options(title: &str, (width, height): (f32, f32), min: (f32, f32), cx: &App) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(width), px(height)),
            cx,
        ))),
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
    std::env::var_os("SEQUELIZER_DEV_BACKGROUND").is_some()
}

/// Starts keeping track of the windows. The app quits when the last one
/// closes.
pub fn start(cx: &mut App) {
    // SEQUELIZER_DEV_DARK, for screenshots.
    let appearance = if std::env::var_os("SEQUELIZER_DEV_DARK").is_some() {
        Appearance::Dark
    } else {
        Appearance::default()
    };
    cx.set_global(Windows {
        frames: Vec::new(),
        appearance,
    });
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
    cx.global::<Windows>()
        .frames
        .iter()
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
    let appearance = cx.global::<Windows>().appearance;
    let opened = cx.open_window_sync(
        options("Sequelizer", WINDOW, WINDOW_MIN, cx),
        |window, cx| {
            time_first_frame(window, cx);
            cx.new(|cx| Frame::new(appearance, window, cx))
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

/// The Home window, opened now if none is open.
fn home(cx: &mut App) -> Option<WindowHandle<Frame>> {
    find(cx, |frame, _| frame.is_home()).or_else(|| new_frame(cx))
}

/// The window in front, if it is one of ours; else Home.
fn front(cx: &mut App) -> Option<WindowHandle<Frame>> {
    let front = cx.active_window().and_then(|w| w.downcast::<Frame>());
    front
        .filter(|f| frames(cx).contains(f))
        .or_else(|| home(cx))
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
            let title = f.read(cx).ok()?.holds(cx);
            Some(crate::Listed {
                id: f.window_id().as_u64(),
                title,
                front: front == Some(f.window_id()),
            })
        })
        .collect();
    cx.set_menus(crate::menus(&listed));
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

/// Opens (or brings forward) `saved`'s window, with `table` opened in it
/// once it is connected: a table ⌘P found on another environment.
pub fn open_saved_table(saved: SavedConnection, table: (Box<str>, Box<str>), cx: &mut App) {
    let id = saved.id;
    if let Some(handle) = find(cx, |frame, _| frame.saved() == Some(id)) {
        in_frame(handle, cx, |frame, _, cx| frame.open_table(table, cx));
        return;
    }
    let credentials = Credentials::of(&saved);
    let target = target_of(&saved);
    let label = saved.name.clone();
    let ready = prepared(target, cx);
    cx.spawn(async move |cx| {
        let target = ready.await;
        let opening = Opening::Connect {
            target,
            credentials: Box::new(credentials),
            label,
            saved: Some(saved),
        };
        let Some(shell) = cx.update(|cx| open_work(opening, cx)) else {
            return;
        };
        // A window closed meanwhile has no table to open.
        shell
            .update(cx, |shell, _, cx| {
                shell.open_table_when_connected(table, cx);
            })
            .ok();
    })
    .detach();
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
    if let Some(handle) = frames(cx)
        .into_iter()
        .find(|f| f.window_id().as_u64() == id)
    {
        in_frame(handle, cx, |_, _, _| ());
    }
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
    let all = frames(cx);
    let front = cx.active_window().map(|w| w.window_id());
    let next = match all.iter().position(|f| Some(f.window_id()) == front) {
        Some(at) => all.get((at + 1) % all.len()),
        None => all.first(),
    };
    if let Some(&next) = next {
        in_frame(next, cx, |_, _, _| ());
    }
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

/// A saved connection changed in a workspace (its database renamed, its
/// environment changed): every Home reads the list again.
pub fn saved_changed(cx: &mut App) {
    for handle in frames(cx) {
        handle
            .update(cx, |frame, window, cx| frame.reread(window, cx))
            // Closing meanwhile: nothing to read for.
            .ok();
    }
}

/// Light or dark, switched in one window: every window follows, and new
/// ones open in it.
pub fn look_everywhere(appearance: Appearance, cx: &mut App) {
    cx.update_global::<Windows, _>(|windows, _| windows.appearance = appearance);
    for handle in frames(cx) {
        handle
            .update(cx, |frame, _, cx| frame.set_look(appearance, cx))
            // Closing meanwhile: nothing to repaint.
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

/// Help › Keyboard Shortcuts, over the window in front.
pub fn show_shortcuts(cx: &mut App) {
    if let Some(handle) = front(cx) {
        in_frame(handle, cx, Frame::show_shortcuts);
    }
}

/// Settings… (⌘,), over the window in front, on `page`.
pub fn show_settings(page: Page, cx: &mut App) {
    settings_at(page, cx);
}

/// Settings over the window in front, on `page`, to act on.
pub fn settings_at(page: Page, cx: &mut App) -> Option<InWindow<Settings>> {
    let frame = front(cx)?;
    in_frame(frame, cx, |frame, window, cx| {
        frame.show_settings(page, window, cx)
    })
    .map(|view| InWindow { frame, view })
}

/// Help › Licences, over the window in front.
pub fn show_licences(cx: &mut App) {
    if let Some(handle) = front(cx) {
        in_frame(handle, cx, Frame::show_licences);
    }
}

/// Home, in its window, asked to show `ask`.
pub fn show_launcher(ask: Ask, cx: &mut App) {
    if let Some(handle) = home(cx) {
        in_frame(handle, cx, |frame, window, cx| {
            frame.show_home(ask, window, cx);
        });
    }
}

/// The workspace for `opening`: the window its saved connection already
/// has, brought forward, or a window of its own. A Home window left idle
/// by it closes (one in the middle of a form stays).
pub fn open_work(opening: Opening, cx: &mut App) -> Option<InWindow<Shell>> {
    let saved = opening.saved_id();
    let existing = saved.and_then(|id| find(cx, |frame, _| frame.saved() == Some(id)));
    let fresh = existing.is_none();
    let frame = match existing {
        Some(frame) => frame,
        None => new_frame(cx)?,
    };
    let view = in_frame(frame, cx, |frame, window, cx| {
        frame.open_work(opening, window, cx)
    })?;
    if fresh {
        let idle: Vec<_> = frames(cx)
            .into_iter()
            .filter(|f| *f != frame)
            .filter(|f| {
                f.read(cx)
                    .is_ok_and(|home| home.is_home() && !home.busy(cx))
            })
            .collect();
        cx.defer(move |cx| {
            for handle in idle {
                handle
                    .update(cx, |_, window, _| window.remove_window())
                    // Already closed: nothing to do.
                    .ok();
            }
        });
    }
    Some(InWindow { frame, view })
}

/// Opens a saved connection's workspace, with its password from the
/// Keychain and its bastion's trusted keys from the store.
///
/// With `statement`, the workspace then opens it in a new tab, unrun: a
/// statement picked from "Pick up where you left off".
pub fn open_saved(saved: SavedConnection, statement: Option<Box<str>>, cx: &App) {
    open_saved_from(saved, statement, None, cx);
}

/// [`open_saved`], with `statement` carried from the window of the
/// environment `from`: its tab says so, and on a protected environment
/// its first run waits for the database's name.
pub fn open_saved_from(
    saved: SavedConnection,
    statement: Option<Box<str>>,
    from: Option<Box<str>>,
    cx: &App,
) {
    let credentials = Credentials::of(&saved);
    let target = target_of(&saved);
    let label = saved.name.clone();
    let ready = prepared(target, cx);
    cx.spawn(async move |cx| {
        let target = ready.await;
        let opening = Opening::Connect {
            target,
            credentials: Box::new(credentials),
            label,
            saved: Some(saved),
        };
        let opened = cx.update(|cx| open_work(opening, cx));
        let (Some(shell), Some(sql)) = (opened, statement) else {
            return;
        };
        // A window closed meanwhile has no tab to open.
        shell
            .update(cx, |shell, window, cx| match from {
                Some(from) => shell.carry_in(&sql, from, window, cx),
                None => shell.new_tab(&sql, window, cx),
            })
            .ok();
    })
    .detach();
}

/// Where a saved connection is, owned for the IO thread. The trusted keys
/// come separately: see [`prepared`].
pub fn target_of(saved: &SavedConnection) -> Target {
    // Copied: the target travels to the IO thread on its own.
    Target {
        host: saved.host.clone(),
        port: saved.port,
        user: saved.user.clone(),
        database: saved.database.clone(),
        tls: saved.tls.into(),
        route: saved.route.clone(),
        trusted_hosts: Box::default(),
        tls_files: crate::db::TlsCopies {
            saved: Some(saved.id),
            ..crate::db::TlsCopies::default()
        },
    }
}

/// `target` ready to connect: with the host keys the person trusted for
/// its bastion and, for a saved connection, the TLS files kept for it,
/// both read from the store just before connecting (so a key trusted a
/// moment ago counts, and listing connections never loads certificates).
pub fn prepared(target: Target, cx: &App) -> impl Future<Output = Target> + use<> {
    // The bastion's address and the connection's id, copied for the
    // store's thread.
    let route = target
        .route
        .as_ref()
        .map(|route| (route.host.clone(), route.port));
    let saved = target.tls_files.saved;
    let asking = (route.is_some() || saved.is_some()).then(|| {
        cx.global::<Local>().ask(move |store| {
            let trusted = match &route {
                Some((host, port)) => store.trusted_host_keys(host, *port)?,
                None => Vec::new(),
            };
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
