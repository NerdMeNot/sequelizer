//! The app's windows: one Connections window (the launcher) and one work
//! window per connection, from the design's F1 anatomy. Opening a saved
//! connection that already has a window brings that window forward.
//!
//! The registry is app state, changed only from the UI thread through
//! `cx.update_global`; a closed window drops out when GPUI says it closed.

use std::future::Future;

use gpui::{
    App, AppContext as _, BorrowAppContext as _, Bounds, Render, Size, Task, TitlebarOptions,
    WindowBounds, WindowHandle, WindowKind, WindowOptions, point, px, size,
};
use sequelizer_store::SavedConnection;

use crate::db::{Connection, Credentials, Target};
use crate::launcher::{Ask, Launcher};
use crate::licences::Licences;
use crate::local::Local;
use crate::settings::{Page, Settings};
use crate::shell::Shell;
use crate::shortcuts::Shortcuts;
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
    /// Already connected: the connection screen's Save and open.
    Open {
        saved: SavedConnection,
        connection: Box<Connection>,
    },
}

impl Opening {
    const fn saved_id(&self) -> Option<i64> {
        match self {
            Self::Connect { saved, .. } => match saved {
                Some(saved) => Some(saved.id),
                None => None,
            },
            Self::Open { saved, .. } => Some(saved.id),
        }
    }
}

struct Work {
    /// The saved connection it works on; `None` for one opened from a URL
    /// or the development switches.
    saved: Option<i64>,
    handle: WindowHandle<Shell>,
}

#[derive(Default)]
pub struct Windows {
    launcher: Option<WindowHandle<Launcher>>,
    shortcuts: Option<WindowHandle<Shortcuts>>,
    licences: Option<WindowHandle<Licences>>,
    settings: Option<WindowHandle<Settings>>,
    work: Vec<Work>,
}

impl gpui::Global for Windows {}

/// The work window's size at first, and the least it can shrink to before
/// the rail, list, editor and results no longer fit.
const WORK: (f32, f32) = (1440., 900.);
const WORK_MIN: (f32, f32) = (900., 560.);
/// The Connections window: a list and one connection's details.
const LAUNCHER: (f32, f32) = (1180., 760.);
const LAUNCHER_MIN: (f32, f32) = (820., 520.);
/// The shortcuts window: two columns of sections, all in view.
const SHORTCUTS: (f32, f32) = (900., 640.);
/// The licences window: one notice line, up to 100 characters, across.
const LICENCES: (f32, f32) = (820., 720.);
const LICENCES_MIN: (f32, f32) = (560., 360.);
/// Settings: the section list and a page of tables beside it.
const SETTINGS: (f32, f32) = (1180., 820.);
const SETTINGS_MIN: (f32, f32) = (860., 520.);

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

/// Starts keeping track of windows: one that closes leaves the registry,
/// and the launcher hears of it (its list marks open connections). The app
/// quits when its last window closes.
pub fn start(cx: &mut App) {
    cx.set_global(Windows::default());
    cx.on_window_closed(|cx, _| {
        let open = cx.windows();
        let launcher = cx.update_global::<Windows, _>(|windows, _| {
            windows.work.retain(|work| {
                open.iter()
                    .any(|w| w.window_id() == work.handle.window_id())
            });
            windows.launcher = windows
                .launcher
                .filter(|l| open.iter().any(|w| w.window_id() == l.window_id()));
            windows.launcher
        });
        if let Some(launcher) = launcher {
            // A window that is closing can't be updated; that's fine.
            launcher.update(cx, |_, _, cx| cx.notify()).ok();
        }
        if open.is_empty() {
            cx.quit();
        }
    })
    .detach();
}

/// The saved connections that have a window now.
pub fn open_ids(cx: &App) -> impl Iterator<Item = i64> + '_ {
    cx.global::<Windows>().work.iter().filter_map(|w| w.saved)
}

/// Shows the Connections window, opening it if need be, and asks it to
/// show `ask`.
/// Opens a window now, as the app launches or a person asks, and `keep`
/// records its handle. GPUI's `open_window` waits a run-loop turn (about
/// 25 ms at start); `open_window_sync` is made public for this by
/// `vendor/PATCHES.md`. A window that could not open is reported and gives
/// `None`. A task, ready at once, so callers may wait on the window.
fn new_window<V: Render>(
    options: WindowOptions,
    build: impl FnOnce(&mut gpui::Window, &mut App) -> gpui::Entity<V> + 'static,
    keep: impl FnOnce(WindowHandle<V>, &mut App) + 'static,
    cx: &mut App,
) -> Task<Option<WindowHandle<V>>> {
    let opened = cx.open_window_sync(options, move |window, cx| {
        time_first_frame(window, cx);
        build(window, cx)
    });
    Task::ready(match opened {
        Ok(handle) => {
            keep(handle, cx);
            Some(handle)
        }
        Err(error) => {
            report(&error);
            None
        }
    })
}

/// When the app started, kept while the start-up baseline times the first
/// window (`SEQUELIZER_BENCH_START`).
pub struct Bench(pub std::time::Instant);

impl gpui::Global for Bench {}

/// The baseline's first window: reports when its first frame starts, then
/// quits. Asked for as it is built, before any frame is drawn.
fn time_first_frame(window: &gpui::Window, cx: &mut App) {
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

/// Help › Keyboard Shortcuts: brings its window forward, or opens it.
pub fn show_shortcuts(cx: &mut App) -> Task<Option<WindowHandle<Shortcuts>>> {
    let open = cx.windows();
    let alive = cx
        .global::<Windows>()
        .shortcuts
        .filter(|s| open.iter().any(|w| w.window_id() == s.window_id()));
    if let Some(handle) = alive {
        // A window closing as it is asked for: nothing to bring forward.
        handle
            .update(cx, |_, window, _| window.activate_window())
            .ok();
        return Task::ready(Some(handle));
    }
    // SEQUELIZER_DEV_DARK, as the other windows read it.
    let appearance = if std::env::var_os("SEQUELIZER_DEV_DARK").is_some() {
        Appearance::Dark
    } else {
        Appearance::default()
    };
    new_window(
        options("Keyboard Shortcuts", SHORTCUTS, SHORTCUTS, cx),
        move |_, cx| cx.new(|cx| Shortcuts::new(appearance, cx)),
        |handle, cx| cx.update_global::<Windows, _>(|windows, _| windows.shortcuts = Some(handle)),
        cx,
    )
}

/// Settings… (⌘,): brings its window forward on `page`, or opens it there.
pub fn show_settings(page: Page, cx: &mut App) -> Task<Option<WindowHandle<Settings>>> {
    let open = cx.windows();
    let alive = cx
        .global::<Windows>()
        .settings
        .filter(|s| open.iter().any(|w| w.window_id() == s.window_id()));
    if let Some(handle) = alive {
        // A window closing as it is asked for: nothing to bring forward.
        handle
            .update(cx, |settings, window, cx| {
                settings.show(page, window, cx);
                window.activate_window();
            })
            .ok();
        return Task::ready(Some(handle));
    }
    // SEQUELIZER_DEV_DARK, as the other windows read it.
    let appearance = if std::env::var_os("SEQUELIZER_DEV_DARK").is_some() {
        Appearance::Dark
    } else {
        Appearance::default()
    };
    new_window(
        options("Settings", SETTINGS, SETTINGS_MIN, cx),
        move |window, cx| cx.new(|cx| Settings::new(appearance, page, window, cx)),
        |handle, cx| cx.update_global::<Windows, _>(|windows, _| windows.settings = Some(handle)),
        cx,
    )
}

/// Help › Licences: brings its window forward, or opens it.
pub fn show_licences(cx: &mut App) -> Task<Option<WindowHandle<Licences>>> {
    let open = cx.windows();
    let alive = cx
        .global::<Windows>()
        .licences
        .filter(|l| open.iter().any(|w| w.window_id() == l.window_id()));
    if let Some(handle) = alive {
        // A window closing as it is asked for: nothing to bring forward.
        handle
            .update(cx, |_, window, _| window.activate_window())
            .ok();
        return Task::ready(Some(handle));
    }
    // SEQUELIZER_DEV_DARK, as the other windows read it.
    let appearance = if std::env::var_os("SEQUELIZER_DEV_DARK").is_some() {
        Appearance::Dark
    } else {
        Appearance::default()
    };
    new_window(
        options("Licences", LICENCES, LICENCES_MIN, cx),
        move |_, cx| cx.new(|_| Licences::new(appearance)),
        |handle, cx| cx.update_global::<Windows, _>(|windows, _| windows.licences = Some(handle)),
        cx,
    )
}

/// The Connections window, asked to show `ask`: brought forward, or opened.
pub fn show_launcher(ask: Ask, cx: &mut App) -> Task<Option<WindowHandle<Launcher>>> {
    let open = cx.windows();
    let alive = cx
        .global::<Windows>()
        .launcher
        .filter(|l| open.iter().any(|w| w.window_id() == l.window_id()));
    if let Some(handle) = alive {
        // A window closing as it is asked for: nothing to show it in.
        handle
            .update(cx, |launcher, window, cx| {
                launcher.show(ask, window, cx);
                window.activate_window();
            })
            .ok();
        return Task::ready(Some(handle));
    }
    new_window(
        options("Connections", LAUNCHER, LAUNCHER_MIN, cx),
        move |window, cx| {
            cx.new(|cx| {
                let mut launcher = Launcher::new(window, cx);
                launcher.show(ask, window, cx);
                launcher
            })
        },
        |handle, cx| cx.update_global::<Windows, _>(|windows, _| windows.launcher = Some(handle)),
        cx,
    )
}

/// Opens a work window for `opening`, or brings forward the one its saved
/// connection already has (dropping a connection opened meanwhile: the
/// window keeps its own).
pub fn open_work(opening: Opening, cx: &mut App) -> Task<Option<WindowHandle<Shell>>> {
    let saved = opening.saved_id();
    let existing = saved.and_then(|id| {
        cx.global::<Windows>()
            .work
            .iter()
            .find(|w| w.saved == Some(id))
            .map(|w| w.handle)
    });
    if let Some(handle) = existing
        && handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return Task::ready(Some(handle));
    }
    let title = match &opening {
        Opening::Connect { label, .. } => label.to_string(),
        Opening::Open { saved, .. } => saved.name.to_string(),
    };
    new_window(
        options(&title, WORK, WORK_MIN, cx),
        move |window, cx| cx.new(|cx| Shell::new(opening, window, cx)),
        move |handle, cx| {
            cx.update_global::<Windows, _>(|windows, _| windows.work.push(Work { saved, handle }));
            notify_launcher(cx);
        },
        cx,
    )
}

/// Opens a saved connection in its own window, with its password from the
/// Keychain and its bastion's trusted keys from the store.
///
/// With `statement`, the window then opens it in a new tab, unrun: a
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
        let opened = cx.update(|cx| open_work(opening, cx)).await;
        let (Some(handle), Some(sql)) = (opened, statement) else {
            return;
        };
        // A window closed meanwhile has no tab to open.
        handle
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

fn notify_launcher(cx: &mut App) {
    if let Some(launcher) = cx.global::<Windows>().launcher {
        // Closed meanwhile: nothing to tell.
        launcher.update(cx, |_, _, cx| cx.notify()).ok();
    }
}

/// A window that could not open: said on stderr, the only place left.
pub fn report(error: &anyhow::Error) {
    let note = format!("Sequelizer could not open a window: {error:#}\n");
    std::io::Write::write_all(&mut std::io::stderr(), note.as_bytes()).ok();
}
