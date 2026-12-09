//! Sequelizer: a native PostgreSQL client. macOS first.

mod assets;
mod connections;
mod db;
mod editor;
mod field;
mod grid;
mod io;
mod local;
mod secrets;
mod shell;
mod theme;
mod ui;
mod units;

use std::io::Write as _;

use gpui::{
    App, AppContext as _, Application, BorrowAppContext as _, Bounds, KeyBinding, Menu, MenuItem,
    SystemMenuType, TitlebarOptions, WindowBounds, WindowOptions, actions, point, px, size,
};

use crate::shell::Shell;

actions!(sequelizer, [Quit, Cancel]);

const WINDOW_SIZE: (f32, f32) = (1440.0, 900.0);

fn main() {
    let launched = std::time::Instant::now();
    Application::new()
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
    cx.on_action(quit);
    editor::bind_keys(cx);
    field::bind_keys(cx);
    shell::bind_keys(cx);
    grid::bind_keys(cx);
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-.", Cancel, None),
    ]);
    cx.set_menus(vec![
        Menu {
            name: "Sequelizer".into(),
            items: vec![
                MenuItem::os_submenu("Services", SystemMenuType::Services),
                MenuItem::separator(),
                MenuItem::action("Quit Sequelizer", Quit),
            ],
        },
        Menu {
            name: "File".into(),
            items: vec![
                MenuItem::action("New Query Tab", shell::NewTab),
                MenuItem::separator(),
                MenuItem::action("Close Tab", shell::CloseTab),
            ],
        },
        Menu {
            name: "View".into(),
            items: vec![
                MenuItem::action("Show or Hide the List", shell::ToggleList),
                MenuItem::action("Switch Light or Dark", shell::ToggleAppearance),
                MenuItem::separator(),
                MenuItem::action("Next Tab", shell::NextTab),
                MenuItem::action("Previous Tab", shell::PreviousTab),
            ],
        },
    ]);
    // One window for now: closing it ends the app, as on the design's first run.
    cx.on_window_closed(|cx| {
        if cx.windows().is_empty() {
            cx.quit();
        }
    })
    .detach();

    let (width, height) = WINDOW_SIZE;
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(width), px(height)),
            cx,
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some("Sequelizer".into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(12.0), px(12.0))),
        }),
        // Below this the rail, list, editor and results no longer fit.
        window_min_size: Some(size(px(900.0), px(560.0))),
        ..WindowOptions::default()
    };
    let measuring = std::env::var_os("SEQUELIZER_BENCH_START").is_some();
    cx.open_window(options, move |window, cx| {
        if measuring {
            // SEQUELIZER_BENCH_START: report the time to the first frame, then
            // quit. For the start-up baseline, never in normal use.
            window.on_next_frame(move |_, cx| {
                let report = format!(
                    "start: first frame {} ms after launch\n",
                    launched.elapsed().as_millis()
                );
                std::io::stdout().write_all(report.as_bytes()).ok();
                cx.quit();
            });
        }
        cx.new(|cx| {
            let mut shell = Shell::new(window, cx);
            shell.dev_open(window, cx);
            shell
        })
    })?;
    cx.activate(true);
    Ok(())
}

fn quit(_: &Quit, cx: &mut App) {
    cx.quit();
}
