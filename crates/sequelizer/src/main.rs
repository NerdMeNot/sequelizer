//! Sequelizer: a native database client. macOS first.

mod ai;
mod ai_reader;
mod ai_switch;
mod assets;
mod charts;
mod connect;
mod db;
mod delimited;
mod editor;
mod field;
mod frame;
mod grid;
mod help;
mod io;
mod licences;
mod local;
mod markdown;
mod motion;
mod outside;
mod secrets;
mod settings;
mod shell;
mod shortcuts;
mod sideways;
mod sql_text;
mod switches;
mod textarea;
mod theme;
mod ui;
mod units;
mod update;
mod windows;

use std::io::Write as _;

use gpui::{
    App, BorrowAppContext as _, KeyBinding, Menu, MenuItem, SystemMenuType, Window, actions,
};

use crate::connect::Ask;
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
        NewWindow,
        CloseWindow,
        Minimize,
        Zoom,
        ShowShortcuts,
        ShowLicences,
        ReportProblem,
        CheckForUpdates,
        ShowSettings,
        CycleWindows
    ]
);

/// The Window menu's item for one window: brings it forward.
#[derive(Debug, Clone, PartialEq, Eq, gpui::Action)]
#[action(namespace = sequelizer, no_json)]
pub struct ShowWindow(pub u64);

/// One open window, as the Window menu lists it.
#[derive(Debug)]
pub struct Listed {
    pub id: u64,
    pub title: gpui::SharedString,
    pub front: bool,
    /// It is on a lake, which has a section of its own.
    pub lake: bool,
}

fn main() {
    // Started by another AI app, to ask through the one that is open: see
    // `outside`. Nothing of the app itself starts.
    #[cfg(unix)]
    if std::env::args_os().nth(1).is_some_and(|what| what == "mcp") {
        // The other app stopped listening: there is nobody to tell.
        outside::helper::run().ok();
        return;
    }
    let launched = std::time::Instant::now();
    help::note_crashes();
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

/// What quitting waits for: tabs and history kept, connections closed.
fn end_well(cx: &App) {
    cx.on_app_quit(|cx| {
        // Files read by the app itself are closed once the windows are gone.
        let closed = db::embedded::quit();
        // Each window's tabs, before the store's thread ends.
        windows::keep_tabs(cx);
        // Before the threads it may still wait on end.
        update::finish(cx);
        // It never ends by itself, and would be waited for.
        outside::stop(cx);
        // Open connections get a moment to close politely.
        cx.update_global::<io::Io, _>(|io, _| io.stop(io::QUIT_GRACE));
        // Queued history writes finish before the store's thread ends.
        cx.update_global::<local::Local, _>(|local, _| local.stop());
        closed
    })
    .detach();
}

fn start(cx: &mut App, launched: std::time::Instant) -> anyhow::Result<()> {
    // Database IO runs on its own thread; it idles until a connection opens.
    cx.set_global(io::Io::start()?);
    // Sequelizer's own file, opened on its own thread.
    cx.set_global(local::Local::start(local::default_path())?);
    local::watch(cx);
    ai_switch::start(cx);
    outside::start(cx);
    update::start(cx);
    shell::start(cx);
    end_well(cx);
    assets::load_fonts(cx)?;
    theme::start(cx);
    windows::start(cx);
    editor::bind_keys(cx);
    field::bind_keys(cx);
    frame::bind_keys(cx);
    connect::bind_keys(cx);
    textarea::bind_keys(cx);
    // After the field's: Up and Down in the explorer's filter move its
    // selection.
    shell::bind_explorer_keys(cx);
    shell::bind_finder_keys(cx);
    shell::bind_filter_keys(cx);
    shell::bind_peek_keys(cx);
    shell::bind_reader_keys(cx);
    shell::bind_keys(cx);
    grid::bind_keys(cx);
    bind_app(cx);
    cx.set_menus(menus(&[], false, update::menu_name(cx))); // whether AI is on isn't read yet
    if std::env::var_os("SEQUELIZER_BENCH_START").is_some() {
        // SEQUELIZER_BENCH_START: the first window reports the time to its
        // first frame, then quits. For the start-up baseline only.
        cx.set_global(windows::Bench(launched));
    }

    if let Some((target, password)) = shell::dev_target() {
        // SEQUELIZER_DEV_PG: straight to a work window on that server.
        let label = format!(
            "{}@{}:{}/{}",
            target.user, target.host, target.port, target.database
        );
        let opening = Opening::Connect {
            target: Box::new(target),
            credentials: Box::new(db::Credentials::password(password)),
            label: label.into(),
            saved: None,
        };
        windows::open_work(opening, None, cx);
    } else {
        windows::launch(dev_ask(), cx);
    }
    // SEQUELIZER_DEV_SHORTCUTS: Settings › Shortcuts at start, for
    // screenshots.
    if switches::var_os("SEQUELIZER_DEV_SHORTCUTS").is_some() {
        windows::show_settings(settings::Page::Shortcuts, cx);
    }
    // SEQUELIZER_DEV_SETTINGS: Settings at start, on a page: `general`, `add`,
    // `add:<vendor>`, `provider:<vendor>`, `pick` or `connection:<id>`. With `add:` and
    // SEQUELIZER_DEV_AI_KEY, that key is typed in; SEQUELIZER_DEV_AI_PRESS=check
    // then presses Check and add.
    if let Some(handle) = switches::var("SEQUELIZER_DEV_SETTINGS")
        .ok()
        .and_then(|page| settings::dev_page(&page))
        .and_then(|page| windows::settings_at(page, cx))
    {
        handle
            .update(cx, |settings, _, cx| {
                if let Ok(key) = switches::var("SEQUELIZER_DEV_AI_KEY") {
                    settings.type_key(&key, cx);
                }
                if switches::var("SEQUELIZER_DEV_AI_PRESS").as_deref() == Ok("check") {
                    settings.press_check(cx);
                }
            })
            .ok();
        // SEQUELIZER_DEV_AI_RAISE=<id>:<level|rows>: asks for that step
        // up once the saved connections are read.
        if let Ok(raise) = switches::var("SEQUELIZER_DEV_AI_RAISE") {
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(1500))
                    .await;
                handle
                    .update(cx, |settings, window, cx| {
                        settings.dev_raise(&raise, window, cx);
                    })
                    .ok();
            })
            .detach();
        }
    }
    // SEQUELIZER_DEV_LICENCES: Settings › Licences at start, for screenshots.
    if switches::var_os("SEQUELIZER_DEV_LICENCES").is_some() {
        windows::show_settings(settings::Page::Licences, cx);
    }
    // SEQUELIZER_DEV_THEN=home|settings|shortcuts|quit: four seconds after
    // start, the window shows that page, for screenshots of moving between
    // its pages, or the app quits as it does on ⌘Q. For development, never in normal use.
    if let Ok(then) = switches::var("SEQUELIZER_DEV_THEN") {
        cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(4))
                .await;
            cx.update(|cx| match then.as_str() {
                "home" => windows::show_launcher(Ask::List, cx),
                "settings" => {
                    windows::show_settings(settings::Page::General, cx);
                }
                "quit" => cx.quit(),
                "shortcuts" => windows::show_settings(settings::Page::Shortcuts, cx),
                _ => {}
            });
        })
        .detach();
    }
    dev_presses(cx);
    if !windows::in_background() {
        cx.activate(true);
    }
    Ok(())
}

/// `SEQUELIZER_DEV_PRESSES=<step>;<step>…` does each in the first window,
/// one a second from five seconds after start, the way a person's hand
/// does. `<x>,<y>` presses there, in points from the window's top left;
/// `~<x>,<y>` only moves the pointer there, `*<x>,<y>` presses twice, `!<x>,<y>` with the right button; `"<words>` types them, a
/// trailing `\n` being return; `^cmd-enter` presses those keys; `+<n>` waits that many seconds more. For
/// development and recordings, never in normal use.
fn dev_presses(cx: &App) {
    let Ok(steps) = switches::var("SEQUELIZER_DEV_PRESSES") else {
        return;
    };
    cx.spawn(async move |cx| {
        let pause = std::time::Duration::from_secs;
        cx.background_executor().timer(pause(4)).await;
        for step in steps.split(';') {
            cx.background_executor().timer(pause(1)).await;
            if let Some(more) = step.strip_prefix('+') {
                let more = more.trim().parse().unwrap_or(0);
                cx.background_executor().timer(pause(more)).await;
            } else if let Some(keys) = step.strip_prefix('^') {
                let keys = dev_shortcut(keys);
                dev_in_window(cx, move |window, cx| {
                    window.dispatch_keystroke(keys, cx);
                });
            } else if let Some(words) = step.strip_prefix('"') {
                for typed in dev_keys(words) {
                    // About as fast as a person types.
                    let beat = std::time::Duration::from_millis(48);
                    cx.background_executor().timer(beat).await;
                    dev_in_window(cx, move |window, cx| {
                        window.dispatch_keystroke(typed, cx);
                    });
                }
            } else {
                // How often it presses: none where it only goes there.
                let (step, button) = match step.strip_prefix('!') {
                    Some(at) => (at, gpui::MouseButton::Right),
                    None => (step, gpui::MouseButton::Left),
                };
                let (place, times) = match step.split_at_checked(1) {
                    Some(("~", at)) => (at, 0),
                    Some(("*", at)) => (at, 2),
                    _ => (step, 1),
                };
                let at = place.split_once(',').and_then(|(x, y)| {
                    let read = |text: &str| text.trim().parse::<f32>().ok().map(gpui::px);
                    Some(gpui::point(read(x)?, read(y)?))
                });
                if let Some(at) = at {
                    dev_in_window(cx, move |window, cx| {
                        dev_press(at, (times, button), window, cx);
                    });
                }
            }
        }
    })
    .detach();
}

/// The first window, for a development switch; one closed since is left.
fn dev_in_window(cx: &gpui::AsyncApp, act: impl FnOnce(&mut Window, &mut App)) {
    cx.update(|cx| {
        if let Some(window) = cx.windows().first().copied() {
            window.update(cx, |_, window, cx| act(window, cx)).ok();
        }
    });
}

/// `cmd-shift-enter` as the keys it is.
fn dev_shortcut(keys: &str) -> gpui::Keystroke {
    let held = |name| keys.split('-').any(|part| part == name);
    gpui::Keystroke {
        modifiers: gpui::Modifiers {
            control: held("ctrl"),
            alt: held("alt"),
            shift: held("shift"),
            platform: held("cmd"),
            function: false,
        },
        key: keys.rsplit('-').next().unwrap_or_default().to_owned(),
        key_char: None,
    }
}

/// The keys that type `words`.
fn dev_keys(words: &str) -> Vec<gpui::Keystroke> {
    let key = |name: String, writes: Option<String>| gpui::Keystroke {
        modifiers: gpui::Modifiers::none(),
        key: name,
        key_char: writes,
    };
    let (words, ends) = words
        .strip_suffix("\\n")
        .map_or((words, false), |words| (words, true));
    words
        .chars()
        .map(|letter| match letter {
            ' ' => key("space".to_owned(), Some(" ".to_owned())),
            _ => key(letter.to_lowercase().to_string(), Some(letter.to_string())),
        })
        .chain(ends.then(|| key("enter".to_owned(), None)))
        .collect()
}

/// The pointer moves to `position`, and presses that many `times`.
fn dev_press(
    position: gpui::Point<gpui::Pixels>,
    (times, button): (usize, gpui::MouseButton),
    window: &mut Window,
    cx: &mut App,
) {
    use gpui::{Modifiers, MouseDownEvent, MouseUpEvent, PlatformInput};

    // The pointer gets there first, as a hand's does.
    let there = PlatformInput::MouseMove(gpui::MouseMoveEvent {
        position,
        ..gpui::MouseMoveEvent::default()
    });
    window.dispatch_event(there, cx);
    for click_count in 1..=times {
        let down = PlatformInput::MouseDown(MouseDownEvent {
            button,
            position,
            modifiers: Modifiers::none(),
            click_count,
            first_mouse: false,
        });
        let up = PlatformInput::MouseUp(MouseUpEvent {
            button,
            position,
            modifiers: Modifiers::none(),
            click_count,
        });
        window.dispatch_event(down, cx);
        window.dispatch_event(up, cx);
    }
}

/// What Home shows first. For development and screenshots:
/// `SEQUELIZER_DEV_OPEN=<url>` opens the More options sheet with that URL
/// read into it (`SEQUELIZER_DEV_PRESS=connect` then presses Connect);
/// `SEQUELIZER_DEV_SAVED=<id>` opens that saved connection. Neither is for
/// normal use.
fn dev_ask() -> Ask {
    if let Ok(url) = switches::var("SEQUELIZER_DEV_OPEN") {
        return Ask::New(Some(url.into()));
    }
    // SEQUELIZER_DEV_EDIT_CONNECTION=<id>: the sheet, editing that one.
    if let Some(id) = switches::var("SEQUELIZER_DEV_EDIT_CONNECTION")
        .ok()
        .and_then(|id| id.parse().ok())
    {
        return Ask::Edit(id);
    }
    switches::var("SEQUELIZER_DEV_SAVED")
        .ok()
        .and_then(|id| id.parse().ok())
        .map_or(Ask::List, |id| Ask::Open(id, windows::Then::AsLeft))
}

/// The app's own shortcuts, which work in every window.
fn bind_app(cx: &mut App) {
    cx.on_action(quit);
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &NewConnection, cx| launch(Ask::New(None), cx));
    cx.on_action(|_: &ShowConnections, cx| launch(Ask::List, cx));
    cx.on_action(|_: &NewWindow, cx| windows::new_window(cx));
    cx.on_action(|_: &CloseWindow, cx| windows::close_front(cx));
    cx.on_action(|_: &Minimize, cx| with_window(cx, |window| window.minimize_window()));
    cx.on_action(|_: &Zoom, cx| with_window(cx, |window| window.zoom_window()));
    cx.on_action(|_: &ShowShortcuts, cx| windows::show_settings(settings::Page::Shortcuts, cx));
    cx.on_action(|_: &ShowLicences, cx| windows::show_settings(settings::Page::Licences, cx));
    cx.on_action(|_: &ReportProblem, cx| help::report(cx));
    cx.on_action(|_: &CheckForUpdates, cx| update::check(cx));
    cx.on_action(|ShowWindow(id): &ShowWindow, cx| windows::bring(*id, cx));
    cx.on_action(|_: &CycleWindows, cx| windows::cycle(cx));
    cx.on_action(|_: &ShowSettings, cx| {
        windows::show_settings(settings::Page::General, cx);
    });
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-,", ShowSettings, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("cmd-alt-h", HideOthers, None),
        KeyBinding::new("cmd-.", Cancel, None),
        KeyBinding::new("cmd-alt-n", NewConnection, None),
        KeyBinding::new("cmd-shift-h", ShowConnections, None),
        KeyBinding::new("cmd-shift-n", NewWindow, None),
        KeyBinding::new("cmd-shift-w", CloseWindow, None),
        KeyBinding::new("cmd-m", Minimize, None),
        KeyBinding::new("cmd-`", CycleWindows, None),
    ]);
}

fn launch(ask: Ask, cx: &mut App) {
    windows::show_launcher(ask, cx);
}

/// Runs `act` on the window in front, if there is one.
fn with_window(cx: &mut App, act: impl FnOnce(&mut Window) + 'static) {
    // Once the key that asked is over: until then the window is in use.
    cx.defer(|cx| {
        if let Some(front) = cx.active_window() {
            // A window closing meanwhile has nothing left to act on.
            front.update(cx, |_, window, _| act(window)).ok();
        }
    });
}

/// The View menu: the places a window shows, Converse among them only
/// while `ai` is on.
fn view_menu(ai: bool, lake: bool) -> Menu {
    let sections = [
        MenuItem::action("Explorer", shell::ShowExplorer),
        MenuItem::action("Query", shell::ShowQuery),
    ]
    .into_iter()
    .chain(ai.then(|| MenuItem::action("Converse", shell::ShowConverse)))
    .chain([
        MenuItem::action("Dashboards", shell::ShowDashboards),
        MenuItem::action("Questions", shell::ShowQuestions),
        // One place in the rail, and one key.
        MenuItem::action(if lake { "Lake" } else { "Optimise" }, shell::ShowOptimise),
    ])
    .chain((!lake).then(|| MenuItem::action("Monitor", shell::ShowMonitor)))
    .chain([MenuItem::separator()]);
    let rest = [
        MenuItem::action("Go to Anything…", shell::GoToObject),
        MenuItem::action("Commands…", shell::Commands),
        MenuItem::action("Back Where You Came From", shell::GoBack),
        MenuItem::action("Forward Again", shell::GoForward),
        MenuItem::action("Show or Hide the List", shell::ToggleList),
        MenuItem::action("Saved SQL", shell::ShowSaved),
        MenuItem::action("Database", shell::ShowDatabase),
        MenuItem::action("What Changed", shell::ShowChanged),
        MenuItem::action("Diagram of the Schema", shell::ShowDiagram),
        MenuItem::action("Switch Light or Dark", shell::ToggleAppearance),
        MenuItem::separator(),
        MenuItem::action("Next Tab", shell::NextTab),
        MenuItem::action("Previous Tab", shell::PreviousTab),
    ];
    Menu {
        name: "View".into(),
        disabled: false,
        items: sections.chain(rest).collect(),
    }
}

/// The menu bar. Edit's items are the editor's: elsewhere (a field, the
/// results) the same keys work, and the items wait for the editor. The
/// Window menu lists `open`, each window one connection (or Home), the
/// one in front ticked.
pub fn menus(open: &[Listed], ai: bool, update: gpui::SharedString) -> Vec<Menu> {
    let window_menu = [
        MenuItem::action("Minimize", Minimize),
        MenuItem::action("Zoom", Zoom),
        MenuItem::separator(),
        MenuItem::action("Connections", ShowConnections),
        MenuItem::action("Cycle Through Windows", CycleWindows),
    ]
    .into_iter()
    .chain((!open.is_empty()).then(MenuItem::separator))
    .chain(open.iter().map(|w| {
        // The menu keeps its own copy of the title.
        MenuItem::action(w.title.clone(), ShowWindow(w.id)).checked(w.front)
    }))
    .collect::<Vec<_>>();
    vec![
        Menu {
            name: "Sequelizer".into(),
            disabled: false,
            items: vec![
                MenuItem::action("About Sequelizer", ShowLicences),
                MenuItem::action(update, CheckForUpdates),
                MenuItem::separator(),
                MenuItem::action("Settings…", ShowSettings),
                MenuItem::separator(),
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
                MenuItem::action("New Window", NewWindow),
                MenuItem::action("New Connection…", NewConnection),
                MenuItem::separator(),
                MenuItem::action("New Query Tab", shell::NewTab),
                MenuItem::action("Open File…", shell::OpenFile),
            ]
            .into_iter()
            .chain(ai.then(|| MenuItem::action("New Conversation", shell::NewConversation)))
            .chain([
                MenuItem::separator(),
                MenuItem::action("Save", shell::SaveSql),
                MenuItem::action("Save As…", shell::SaveSqlAs),
                MenuItem::action("Save to a File…", shell::SaveToFile),
                MenuItem::separator(),
                MenuItem::action("Close Tab", shell::CloseTab),
                MenuItem::action("Reopen Closed Tab", shell::ReopenTab),
                MenuItem::action("Close Window", CloseWindow),
            ])
            .collect(),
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
        view_menu(ai, open.iter().any(|w| w.front && w.lake)),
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
            items: window_menu,
        },
        help_menu(ai),
    ]
}

/// Named Help, so macOS adds its menu search to it.
fn help_menu(ai: bool) -> Menu {
    Menu {
        name: "Help".into(),
        disabled: false,
        items: [
            MenuItem::action("Keyboard Shortcuts", ShowShortcuts),
            MenuItem::action("Licences", ShowLicences),
            MenuItem::separator(),
            MenuItem::action("Report a Problem…", ReportProblem),
        ]
        .into_iter()
        .chain(
            ai.then(|| {
                MenuItem::action("Copy Conversation for Debugging…", shell::CopyConversation)
            }),
        )
        .collect(),
    }
}

fn quit(_: &Quit, cx: &mut App) {
    windows::quit(cx);
}

#[cfg(test)]
mod tests {
    use gpui::MenuItem;

    use super::{Listed, ShowWindow, menus};

    #[test]
    fn the_window_menu_lists_each_window_with_the_one_in_front_ticked() {
        let open = [
            Listed {
                id: 7,
                title: "orders staging".into(),
                front: true,
                lake: false,
            },
            Listed {
                id: 9,
                title: "Connections".into(),
                front: false,
                lake: true,
            },
        ];
        let all = menus(&open, true, "Check for Updates…".into());
        let window = all.iter().find(|m| m.name == "Window").unwrap();
        let listed: Vec<(String, bool, Option<u64>)> = window
            .items
            .iter()
            .filter_map(|item| match item {
                MenuItem::Action {
                    name,
                    action,
                    checked,
                    ..
                } => Some((
                    name.to_string(),
                    *checked,
                    action.as_any().downcast_ref::<ShowWindow>().map(|w| w.0),
                )),
                _ => None,
            })
            .filter(|(_, _, id)| id.is_some())
            .collect();
        assert_eq!(
            listed,
            vec![
                ("orders staging".to_owned(), true, Some(7)),
                ("Connections".to_owned(), false, Some(9)),
            ]
        );
        // With no window listed, no separator is left hanging at the end.
        let none = menus(&[], false, "Check for Updates…".into());
        let window = none.iter().find(|m| m.name == "Window").unwrap();
        assert!(matches!(window.items.last(), Some(MenuItem::Action { .. })));
    }
}
