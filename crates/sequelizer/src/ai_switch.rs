//! Whether AI is on, as every window sees it: the app's switch and each
//! saved connection's (`sequelizer-engine`'s `AiSwitches`), read from the
//! store as the app starts and kept here so drawing never waits for it.
//!
//! Off means gone: a view draws nothing of AI unless [`on`] says so, and
//! ends what it was doing when this changes (`observe_global`). It is not
//! the only guard: whatever asks a model reads the store's own answer
//! first (`assistant.rs`'s `read_rules`).

use gpui::{App, BorrowAppContext as _, SharedString, Task};
use sequelizer_engine::{AiSwitches, Surface};
use sequelizer_store::{Actor, Audit, SavedConnection, Scope, Store};

use crate::local::Local;

/// The switches, once read. Until then, and where they can't be read,
/// nothing of AI is shown.
#[derive(Default)]
pub struct Switches {
    read: Option<AiSwitches>,
    /// Why the last change wasn't kept.
    trouble: Option<SharedString>,
    /// Changes so far: only the newest one's answer counts.
    changes: u64,
}

impl gpui::Global for Switches {}

/// One change a person makes.
enum Change {
    App(bool),
    Connection {
        saved: Box<SavedConnection>,
        on: bool,
    },
    ProtectedStartOff(bool),
    /// Other AI apps may ask through Sequelizer.
    Outside(bool),
}

/// Reads the switches; every window follows once they are in.
pub fn start(cx: &mut App) {
    cx.set_global(Switches::default());
    // `SEQUELIZER_DEV_AI_OFF=app|<connection id>` turns AI off there first
    // (it writes the store). For development, never in normal use.
    let dev = crate::switches::var("SEQUELIZER_DEV_AI_OFF").ok();
    let reading = cx.global::<Local>().ask(move |store| {
        if let Some(what) = dev {
            dev_off(store, &what);
        }
        store.ai_switches()
    });
    cx.spawn(async move |cx| {
        let read = reading.await;
        cx.update(|cx| settle(0, read, cx));
    })
    .detach();
}

fn dev_off(store: &mut Store, what: &str) {
    let note = audit("", "", "-- AI turned off for development", None);
    let turned = match what.parse::<i64>() {
        Ok(id) => match store.connections() {
            Ok(all) => all
                .iter()
                .find(|saved| saved.id == id)
                .map_or(Ok(()), |saved| {
                    store.set_ai_on_connection(id, saved.environment.protection, false, &note)
                }),
            Err(error) => Err(error),
        },
        Err(_) if what == "app" => store.set_ai_in_app(false, &note),
        Err(_) => Ok(()),
    };
    // Only a development aid: a failed write shows as AI still on.
    turned.ok();
}

/// Takes what the store says after change number `asked`.
fn settle(asked: u64, read: Option<Result<AiSwitches, sequelizer_store::Error>>, cx: &mut App) {
    cx.update_global::<Switches, _>(|switches, _| {
        if switches.changes != asked {
            return;
        }
        match read {
            Some(Ok(read)) => {
                switches.read = Some(read);
                switches.trouble = None;
            }
            Some(Err(error)) => switches.trouble = Some(format!("Not kept: {error}").into()),
            None => switches.trouble = Some("Not kept: Sequelizer’s own file isn’t open.".into()),
        }
    });
    // What is drawn of AI is decided as it is drawn, in every window.
    cx.refresh_windows();
    crate::windows::refresh_menus(cx);
}

/// Reads the switches again: a connection was saved, which may start with
/// AI off, or forgotten. Done once they are in.
pub fn read_again(cx: &mut App) -> Task<()> {
    let asked = cx.global::<Switches>().changes;
    let reading = cx.global::<Local>().ask(|store| store.ai_switches());
    cx.spawn(async move |cx| {
        let read = reading.await;
        cx.update(|cx| settle(asked, read, cx));
    })
}

/// The switches, once read.
pub fn read(cx: &App) -> Option<&AiSwitches> {
    cx.try_global::<Switches>()?.read.as_ref()
}

/// Why the last change wasn't kept, if it wasn't.
pub fn trouble(cx: &App) -> Option<SharedString> {
    // A cheap reference to the text.
    cx.try_global::<Switches>()?.trouble.clone()
}

/// Whether AI is on for the saved `connection` (`None`: one that isn't
/// saved), so what is AI's is drawn.
pub fn on(connection: Option<i64>, cx: &App) -> bool {
    read(cx).is_some_and(|switches| switches.on(connection))
}

/// Whether AI is known to be off there: what it is doing ends. Not known
/// yet is neither.
pub fn is_off(connection: Option<i64>, cx: &App) -> bool {
    read(cx).is_some_and(|switches| !switches.on(connection))
}

/// Whether AI is on in the app at all.
pub fn in_app(cx: &App) -> bool {
    on(None, cx)
}

/// Turns AI on or off in the whole app.
pub fn turn_app(on: bool, cx: &mut App) {
    turn(Change::App(on), cx);
}

/// Turns AI on or off for one saved connection.
pub fn turn_connection(saved: SavedConnection, on: bool, cx: &mut App) {
    let saved = Box::new(saved);
    turn(Change::Connection { saved, on }, cx);
}

/// Whether new connections to a protected environment start with AI off.
pub fn start_protected_off(off: bool, cx: &mut App) {
    turn(Change::ProtectedStartOff(off), cx);
}

/// Lets other AI apps ask through Sequelizer, or ends it.
pub fn turn_outside(on: bool, cx: &mut App) {
    turn(Change::Outside(on), cx);
}

/// Makes `change`. Off holds from this moment, kept or not; on, only once
/// it is kept.
fn turn(change: Change, cx: &mut App) {
    let asked = cx.update_global::<Switches, _>(|switches, _| {
        switches.changes += 1;
        if let Some(read) = &mut switches.read {
            match &change {
                Change::App(false) => read.app = false,
                Change::Connection { saved, on: false } => {
                    read.off.insert(saved.id);
                }
                Change::Outside(false) => read.outside = false,
                Change::App(true)
                | Change::Outside(true)
                | Change::Connection { on: true, .. }
                | Change::ProtectedStartOff(_) => {}
            }
        }
        switches.changes
    });
    cx.refresh_windows();
    crate::windows::refresh_menus(cx);
    let keeping = cx.global::<Local>().ask(move |store| {
        keep(store, &change)?;
        store.ai_switches()
    });
    cx.spawn(async move |cx| {
        let kept = keeping.await;
        cx.update(|cx| settle(asked, kept, cx));
    })
    .detach();
}

const fn word(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

fn audit<'a>(
    connection: &'a str,
    database: &'a str,
    sql: &'a str,
    by: Option<&'a str>,
) -> Audit<'a> {
    Audit {
        scope: Scope {
            connection,
            database,
        },
        actor: Actor::Person,
        surface: Surface::Work,
        sql,
        question: None,
        approved_by: by,
        outcome: "ok",
    }
}

fn keep(store: &mut Store, change: &Change) -> Result<(), sequelizer_store::Error> {
    match change {
        Change::App(on) => {
            let what = format!("-- AI in Sequelizer: {}", word(*on));
            store.set_ai_in_app(*on, &audit("", "", &what, None))
        }
        Change::Connection { saved, on } => {
            let what = format!("-- AI on {}: {}", saved.title(), word(*on));
            let note = audit(&saved.name, &saved.database, &what, Some(&saved.user));
            store.set_ai_on_connection(saved.id, saved.environment.protection, *on, &note)
        }
        Change::Outside(on) => {
            let what = format!("-- Other AI apps may ask: {}", word(*on));
            store.set_ai_outside(*on, &audit("", "", &what, None))
        }
        Change::ProtectedStartOff(off) => {
            let starts = if *off { "off" } else { "suggest only" };
            let what = format!("-- New protected connections start with AI: {starts}");
            store.set_ai_protected_start_off(*off, &audit("", "", &what, None))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use gpui::TestAppContext;
    use sequelizer_engine::{Engine, TlsMode};
    use sequelizer_store::{ConnectionSettings, Joining, PasswordFrom};

    use super::*;

    fn until(cx: &TestAppContext, what: &str, done: impl Fn(&App) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            if cx.read(&done) {
                return;
            }
            assert!(Instant::now() < deadline, "waited for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// A connection saved while new protected ones start with AI off is
    /// known to be off as soon as the switches are read again, which the
    /// form does before its window opens: its buttons showed otherwise.
    #[gpui::test]
    fn a_connection_that_starts_off_is_known_to_be(cx: &TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            cx.set_global(Local::start(None).unwrap());
            assert!(!on(None, cx), "nothing is shown before they are read");
            start(cx);
            assert!(!on(None, cx) && !is_off(None, cx));
        });
        until(cx, "the switches", |cx| on(None, cx));
        cx.update(|cx| start_protected_off(true, cx));
        until(cx, "it kept", |cx| {
            read(cx).is_some_and(|switches| switches.protected_start_off)
        });

        let saving = cx.read(|cx| {
            cx.global::<Local>().ask(|store| {
                let environments = store.environments().unwrap();
                let protected = environments.iter().find(|e| e.is_protected()).unwrap();
                store.save_connection(
                    None,
                    &ConnectionSettings {
                        name: "shop",
                        engine: Engine::Postgres,
                        host: "db.internal",
                        port: 5432,
                        database: "shop",
                        user: "app",
                        tls: TlsMode::Verify,
                        environment: protected.id,
                        ai_access: sequelizer_engine::AiAccess::SuggestOnly,
                        way: None,
                        joining: Joining::New("shop"),
                        replica: false,
                        password: &PasswordFrom::System,
                        lake: None,
                        keys: None,
                        file: None,
                    },
                )
            })
        });
        let id = cx.foreground_executor().block_on(saving).unwrap().unwrap();
        cx.update(|cx| read_again(cx).detach());
        until(cx, "it off", |cx| is_off(Some(id), cx));
        assert!(cx.read(|cx| on(None, cx)));
    }
}
