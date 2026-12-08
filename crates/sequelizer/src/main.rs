//! Sequelizer: a native PostgreSQL client. macOS first.

mod editor;
mod shell;
mod theme;

use std::io::Write as _;

use gpui::{
    App, AppContext as _, Application, Bounds, KeyBinding, Menu, MenuItem, SystemMenuType,
    TitlebarOptions, WindowBounds, WindowOptions, actions, point, px, size,
};

use crate::shell::Shell;

actions!(sequelizer, [Quit, CloseWindow]);

const WINDOW_SIZE: (f32, f32) = (1440.0, 900.0);

fn main() {
    Application::new().run(|cx: &mut App| {
        if let Err(error) = start(cx) {
            std::io::stderr()
                .write_all(format!("Sequelizer could not open its window: {error:#}\n").as_bytes())
                .ok();
            std::process::exit(1);
        }
    });
}

fn start(cx: &mut App) -> anyhow::Result<()> {
    cx.on_action(quit);
    editor::bind_keys(cx);
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
    ]);
    cx.set_menus(vec![Menu {
        name: "Sequelizer".into(),
        items: vec![
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Quit Sequelizer", Quit),
        ],
    }]);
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
        ..WindowOptions::default()
    };
    cx.open_window(options, |window, cx| cx.new(|cx| Shell::new(window, cx)))?;
    cx.activate(true);
    Ok(())
}

fn quit(_: &Quit, cx: &mut App) {
    cx.quit();
}
