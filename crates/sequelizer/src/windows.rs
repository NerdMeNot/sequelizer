//! The app's one window (`frame`): Connections, a workspace per open
//! connection, and Settings, Keyboard Shortcuts and Licences, each a page
//! of it. Opening a saved connection that already has a workspace shows
//! that one.
//!
//! The window's handle is app state, changed only from the UI thread
//! through `cx.update_global`; it drops out when GPUI says it closed.

use std::future::Future;

use gpui::{
    App, AppContext, BorrowAppContext as _, Bounds, Context, Entity, Size, TitlebarOptions, Window,
    WindowBounds, WindowHandle, WindowKind, WindowOptions, point, px, size,
};
use sequelizer_store::SavedConnection;

use crate::db::{Connection, Credentials, Target};
use crate::frame::Frame;
use crate::launcher::Ask;
use crate::local::Local;
use crate::settings::{Page, Settings};
use crate::shell::Shell;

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
    /// Already connected: the connection screen's Save and open.
    Open {
        saved: SavedConnection,
        connection: Box<Connection>,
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

/// The app's window, while it is open.
#[derive(Default)]
pub struct Windows {
    frame: Option<WindowHandle<Frame>>,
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

/// Starts keeping track of the window. The app quits when it closes.
pub fn start(cx: &mut App) {
    cx.set_global(Windows::default());
    cx.on_window_closed(|cx, _| {
        let open = cx.windows();
        cx.update_global::<Windows, _>(|windows, _| {
            windows.frame = windows
                .frame
                .filter(|f| open.iter().any(|w| w.window_id() == f.window_id()));
        });
        if open.is_empty() {
            cx.quit();
        }
    })
    .detach();
}

/// A page's view in the window, to act on later.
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

/// The window, opened now if it isn't open. GPUI's `open_window` waits a
/// run-loop turn (about 25 ms at start); `open_window_sync` is made public
/// for this by `vendor/PATCHES.md`. A window that could not open is
/// reported and gives `None`.
fn frame(cx: &mut App) -> Option<WindowHandle<Frame>> {
    let open = cx.windows();
    let alive = cx
        .global::<Windows>()
        .frame
        .filter(|f| open.iter().any(|w| w.window_id() == f.window_id()));
    if alive.is_some() {
        return alive;
    }
    let opened = cx.open_window_sync(
        options("Sequelizer", WINDOW, WINDOW_MIN, cx),
        |window, cx| {
            time_first_frame(window, cx);
            cx.new(|cx| Frame::new(window, cx))
        },
    );
    match opened {
        Ok(handle) => {
            cx.update_global::<Windows, _>(|windows, _| windows.frame = Some(handle));
            Some(handle)
        }
        Err(error) => {
            report(&error);
            None
        }
    }
}

/// Acts on the window's frame, opening the window if need be, and brings
/// it forward. `None` when there is no window to act on.
fn in_frame<R>(
    cx: &mut App,
    act: impl FnOnce(&mut Frame, &mut Window, &mut Context<Frame>) -> R,
) -> Option<(WindowHandle<Frame>, R)> {
    let handle = frame(cx)?;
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
        .map(|done| (handle, done))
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

/// Help › Keyboard Shortcuts, in the window.
pub fn show_shortcuts(cx: &mut App) {
    in_frame(cx, Frame::show_shortcuts);
}

/// Settings… (⌘,), in the window on `page`.
pub fn show_settings(page: Page, cx: &mut App) {
    settings_at(page, cx);
}

/// Settings in the window on `page`, to act on.
pub fn settings_at(page: Page, cx: &mut App) -> Option<InWindow<Settings>> {
    in_frame(cx, |frame, window, cx| {
        frame.show_settings(page, window, cx)
    })
    .map(|(frame, view)| InWindow { frame, view })
}

/// Help › Licences, in the window.
pub fn show_licences(cx: &mut App) {
    in_frame(cx, Frame::show_licences);
}

/// Connections, asked to show `ask`.
pub fn show_launcher(ask: Ask, cx: &mut App) {
    in_frame(cx, |frame, window, cx| frame.show_home(ask, window, cx));
}

/// The workspace for `opening`: a new one, or the one its saved connection
/// already has.
pub fn open_work(opening: Opening, cx: &mut App) -> Option<InWindow<Shell>> {
    in_frame(cx, |frame, window, cx| frame.open_work(opening, window, cx))
        .map(|(frame, view)| InWindow { frame, view })
}

/// Opens a saved connection's workspace, with its password from the
/// Keychain and its bastion's trusted keys from the store.
///
/// With `statement`, the workspace then opens it in a new tab, unrun: a
/// statement picked from "Pick up where you left off".
pub fn open_saved(saved: SavedConnection, statement: Option<Box<str>>, cx: &App) {
    let credentials = Credentials::of(&saved);
    let target = target_of(&saved);
    let label = saved.name.clone();
    let ready = with_trusted_hosts(target, cx);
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
            .update(cx, |shell, window, cx| shell.new_tab(&sql, window, cx))
            .ok();
    })
    .detach();
}

/// Where a saved connection is, owned for the IO thread. The trusted keys
/// come separately: see [`with_trusted_hosts`].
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
    }
}

/// `target` with the host keys the person trusted for its bastion, read
/// from the store just before connecting, so a key trusted a moment ago
/// counts. Without a bastion there is nothing to read.
pub fn with_trusted_hosts(target: Target, cx: &App) -> impl Future<Output = Target> + use<> {
    let asking = target.route.as_ref().map(|route| {
        // The bastion's address, copied for the store's thread.
        let (host, port) = (route.host.clone(), route.port);
        cx.global::<Local>()
            .ask(move |store| store.trusted_host_keys(&host, port))
    });
    async move {
        let trusted = match asking {
            Some(asking) => asking.await,
            None => None,
        };
        match trusted {
            // A store that can't be read trusts nothing beyond known_hosts.
            Some(Ok(keys)) => Target {
                trusted_hosts: keys.into_boxed_slice(),
                ..target
            },
            _ => target,
        }
    }
}

/// A window that could not open: said on stderr, the only place left.
pub fn report(error: &anyhow::Error) {
    let note = format!("Sequelizer could not open a window: {error:#}\n");
    std::io::Write::write_all(&mut std::io::stderr(), note.as_bytes()).ok();
}
