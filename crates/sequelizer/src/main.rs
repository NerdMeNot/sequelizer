//! Sequelizer: a native PostgreSQL client. macOS first.

mod assets;
mod checks;
mod connections;
mod db;
mod delimited;
mod editor;
mod field;
mod grid;
mod io;
mod launcher;
mod local;
mod secrets;
mod shell;
mod shortcuts;
mod theme;
mod ui;
mod units;
mod windows;

use std::io::Write as _;

use gpui::{
    AnyWindowHandle, App, BorrowAppContext as _, KeyBinding, Menu, MenuItem, SystemMenuType,
    Window, actions,
};

use crate::launcher::Ask;
use crate::windows::Opening;

actions!(
    sequelizer,
    [
        Quit,
        Cancel,
        Hide,
        HideOthers,
        ShowAll,
        NewConnection,
        ShowConnections,
        CloseWindow,
        Minimize,
        Zoom,
        ShowShortcuts
    ]
);

fn main() {
    let launched = std::time::Instant::now();
    gpui_platform::application()
        .with_assets(assets::Assets)
        .run(move |cx: &mut App| {
            if let Err(error) = start(cx, launched) {
                std::io::stderr()
                    .write_all(
                        format!("Sequelizer could not open its window: {error:#}\n").as_bytes(),
                    )
                    .ok();
                std::process::exit(1);
            }
        });
}

fn start(cx: &mut App, launched: std::time::Instant) -> anyhow::Result<()> {
    // Database IO runs on its own thread; it idles until a connection opens.
    cx.set_global(io::Io::start()?);
    // Sequelizer's own file, opened on its own thread.
    cx.set_global(local::Local::start(local::default_path())?);
    cx.on_app_quit(|cx| {
        // Open connections get a moment to close politely.
        cx.update_global::<io::Io, _>(|io, _| io.stop(io::QUIT_GRACE));
        // Queued history writes finish before the store's thread ends.
        cx.update_global::<local::Local, _>(|local, _| local.stop());
        async {}
    })
    .detach();
    assets::load_fonts(cx)?;
    windows::start(cx);
    editor::bind_keys(cx);
    field::bind_keys(cx);
    // After the field's: Up and Down in the explorer's filter move its
    // selection.
    shell::bind_explorer_keys(cx);
    shell::bind_finder_keys(cx);
    shell::bind_filter_keys(cx);
    shell::bind_peek_keys(cx);
    shell::bind_keys(cx);
    grid::bind_keys(cx);
    bind_app(cx);
    cx.set_menus(menus());

    let first = if let Some((target, password)) = shell::dev_target() {
        // SEQUELIZER_DEV_PG: straight to a work window on that server.
        let label = format!(
            "{}@{}:{}/{}",
            target.user, target.host, target.port, target.database
        );
        let opening = Opening::Connect {
            target,
            credentials: Box::new(db::Credentials::password(password)),
            label: label.into(),
            saved: None,
        };
        let opening = windows::open_work(opening, cx);
        cx.spawn(async move |_| opening.await.map(AnyWindowHandle::from))
    } else {
        let opening = windows::show_launcher(dev_ask(), cx);
        cx.spawn(async move |_| opening.await.map(AnyWindowHandle::from))
    };
    // SEQUELIZER_DEV_SHORTCUTS: Help › Keyboard Shortcuts at start, for
    // screenshots.
    if std::env::var_os("SEQUELIZER_DEV_SHORTCUTS").is_some() {
        windows::show_shortcuts(cx).detach();
    }
    if std::env::var_os("SEQUELIZER_BENCH_START").is_some() {
        // SEQUELIZER_BENCH_START: report the time to the first frame, then
        // quit. For the start-up baseline, never in normal use.
        cx.spawn(async move |cx| {
            let Some(first) = first.await else { return };
            // A window gone before its first frame has nothing to time.
            first
                .update(cx, |_, window, _| {
                    window.on_next_frame(move |_, cx| {
                        let report = format!(
                            "start: first frame {} ms after launch\n",
                            launched.elapsed().as_millis()
                        );
                        std::io::stdout().write_all(report.as_bytes()).ok();
                        cx.quit();
                    });
                })
                .ok();
        })
        .detach();
    } else {
        // Kept until the window opens: dropping it would cancel the window.
        first.detach();
    }
    if !windows::in_background() {
        cx.activate(true);
    }
    Ok(())
}

/// What the Connections window shows first. For development and
/// screenshots: `SEQUELIZER_DEV_OPEN=<url>` opens the connection screen
/// with that URL typed in (`SEQUELIZER_DEV_PRESS=test|save|connect` then
/// presses that button); `SEQUELIZER_DEV_SAVED=<id>` opens that saved
/// connection. Neither is for normal use.
fn dev_ask() -> Ask {
    if let Ok(url) = std::env::var("SEQUELIZER_DEV_OPEN") {
        return Ask::New(Some(url.into()));
    }
    std::env::var("SEQUELIZER_DEV_SAVED")
        .ok()
        .and_then(|id| id.parse().ok())
        .map_or(Ask::List, Ask::Open)
}

/// The app's own shortcuts, which work in every window.
fn bind_app(cx: &mut App) {
    cx.on_action(quit);
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &NewConnection, cx| launch(Ask::New(None), cx));
    cx.on_action(|_: &ShowConnections, cx| launch(Ask::List, cx));
    cx.on_action(|_: &CloseWindow, cx| with_window(cx, Window::remove_window));
    cx.on_action(|_: &Minimize, cx| with_window(cx, |window| window.minimize_window()));
    cx.on_action(|_: &Zoom, cx| with_window(cx, |window| window.zoom_window()));
    cx.on_action(|_: &ShowShortcuts, cx| windows::show_shortcuts(cx).detach());
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("cmd-alt-h", HideOthers, None),
        KeyBinding::new("cmd-.", Cancel, None),
        KeyBinding::new("cmd-n", NewConnection, None),
        KeyBinding::new("cmd-shift-o", ShowConnections, None),
        KeyBinding::new("cmd-shift-w", CloseWindow, None),
        KeyBinding::new("cmd-m", Minimize, None),
    ]);
}

fn launch(ask: Ask, cx: &mut App) {
    windows::show_launcher(ask, cx).detach();
}

/// Runs `act` on the window in front, if there is one.
fn with_window(cx: &mut App, act: impl FnOnce(&mut Window)) {
    if let Some(front) = cx.active_window() {
        // A window closing meanwhile has nothing left to act on.
        front.update(cx, |_, window, _| act(window)).ok();
    }
}

/// The menu bar. Edit's items are the editor's: elsewhere (a field, the
/// results) the same keys work, and the items wait for the editor.
fn menus() -> Vec<Menu> {
    vec![
        Menu {
            name: "Sequelizer".into(),
            disabled: false,
            items: vec![
                MenuItem::os_submenu("Services", SystemMenuType::Services),
                MenuItem::separator(),
                MenuItem::action("Hide Sequelizer", Hide),
                MenuItem::action("Hide Others", HideOthers),
                MenuItem::action("Show All", ShowAll),
                MenuItem::separator(),
                MenuItem::action("Quit Sequelizer", Quit),
            ],
        },
        Menu {
            name: "File".into(),
            disabled: false,
            items: vec![
                MenuItem::action("New Connection…", NewConnection),
                MenuItem::action("Connections", ShowConnections),
                MenuItem::separator(),
                MenuItem::action("New Query Tab", shell::NewTab),
                MenuItem::separator(),
                MenuItem::action("Save", shell::SaveSql),
                MenuItem::action("Save As…", shell::SaveSqlAs),
                MenuItem::separator(),
                MenuItem::action("Close Tab", shell::CloseTab),
                MenuItem::action("Close Window", CloseWindow),
            ],
        },
        Menu {
            name: "Edit".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Undo", editor::Undo),
                MenuItem::action("Redo", editor::Redo),
                MenuItem::separator(),
                MenuItem::action("Cut", editor::Cut),
                MenuItem::action("Copy", editor::Copy),
                MenuItem::action("Paste", editor::Paste),
                MenuItem::action("Select All", editor::SelectAll),
                MenuItem::separator(),
                MenuItem::action("Toggle Comment", editor::ToggleComment),
            ],
        },
        Menu {
            name: "View".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Go to Object…", shell::GoToObject),
                MenuItem::action("Commands…", shell::Commands),
                MenuItem::action("Show or Hide the List", shell::ToggleList),
                MenuItem::action("Saved SQL", shell::ShowSaved),
                MenuItem::action("Database Overview", shell::ShowOverview),
                MenuItem::action("Switch Light or Dark", shell::ToggleAppearance),
                MenuItem::separator(),
                MenuItem::action("Next Tab", shell::NextTab),
                MenuItem::action("Previous Tab", shell::PreviousTab),
            ],
        },
        Menu {
            name: "Query".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Run Statement", editor::RunStatement),
                MenuItem::action("Run All Statements", editor::RunAll),
                MenuItem::action("Explain", editor::Explain),
                MenuItem::action("Explain with Actual Times", editor::ExplainRun),
                MenuItem::action("Stop", Cancel),
            ],
        },
        Menu {
            name: "Window".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Minimize", Minimize),
                MenuItem::action("Zoom", Zoom),
                MenuItem::separator(),
                MenuItem::action("Connections", ShowConnections),
            ],
        },
        // Named Help, so macOS adds its menu search to it.
        Menu {
            name: "Help".into(),
            disabled: false,
            items: vec![MenuItem::action("Keyboard Shortcuts", ShowShortcuts)],
        },
    ]
}

fn quit(_: &Quit, cx: &mut App) {
    cx.quit();
}
