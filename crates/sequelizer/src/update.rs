//! Going to a newer Sequelizer, from Settings › About: looked for when the
//! person asks, or once a day where they turned that on, then downloaded,
//! checked (`sequelizer-update`) and put in this one's place as it quits.
//! What the person has is in Sequelizer's own folder, which none of this
//! touches.
//!
//! One state for the app ([`Update`], a global): every window draws the
//! same one.

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{
    App, BorrowAppContext as _, Div, InteractiveElement as _, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, div, prelude::FluentBuilder as _, px, rgb,
};
use sequelizer_update::{Laid, Place, Release, Version, newest};
use tokio::sync::watch;
use tokio::task::AbortHandle;

use crate::assets::Icon;
use crate::io::Io;
use crate::local::Local;
use crate::settings::{ON_OFF, WIDE, row, sheet};
use crate::theme::Palette;
use crate::theme::size::{ICON, RADIUS, S2, S3};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, icon, segmented};
use crate::{units, windows};

/// Whether to look once a day, and when that was last done.
const DAILY: &str = "update.daily";
const LOOKED: &str = "update.looked";
const DAY: Duration = Duration::from_hours(24);
/// How long after the app opened it looks: never while it starts.
const SETTLED: Duration = Duration::from_secs(20);
/// How often a download's progress is drawn.
const DRAWN: Duration = Duration::from_millis(150);

enum Stage {
    /// Not looked yet.
    Unasked,
    Looking,
    /// There is none newer.
    Newest,
    /// One is out.
    Out,
    Getting {
        here: u64,
        stop: AbortHandle,
    },
    Checking,
    /// Checked, and waiting beside the app.
    Ready(Laid),
    Failed(SharedString),
}

/// Where going to a newer version has got to.
pub struct Update {
    stage: Stage,
    /// The newer one that is out, once one was found.
    out: Option<Release>,
    /// Where it would go, or why it can't go there.
    place: Option<Result<Place, SharedString>>,
    /// Looks once a day, while that is wanted.
    daily: Option<Task<()>>,
    /// Things asked so far: only the newest one's answer counts.
    asked: u64,
}

impl gpui::Global for Update {}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// The version that runs. `SEQUELIZER_DEV_VERSION` says another, to try
/// going from it to a real one. For development, never in normal use.
fn running() -> SharedString {
    crate::switches::var("SEQUELIZER_DEV_VERSION")
        .map_or_else(|_| env!("CARGO_PKG_VERSION").into(), Into::into)
}

/// Reads whether to look each day. Nothing is asked of the network here.
pub fn start(cx: &mut App) {
    cx.set_global(Update {
        stage: Stage::Unasked,
        out: None,
        place: None,
        daily: None,
        asked: 0,
    });
    let kept = cx
        .global::<Local>()
        .ask(|store| store.setting(DAILY).ok().flatten().is_some());
    cx.spawn(async move |cx| {
        if kept.await != Some(true) {
            return;
        }
        cx.update(|cx| {
            let daily = look_each_day(SETTLED, cx);
            set(cx, |update| update.daily = Some(daily));
        });
    })
    .detach();
}

/// After `first`, looks if a day has passed since the last time, and again
/// each day for as long as what this gives is kept.
fn look_each_day(first: Duration, cx: &App) -> Task<()> {
    cx.spawn(async move |cx| {
        cx.background_executor().timer(first).await;
        loop {
            let last = cx.update(|cx| cx.global::<Local>().ask(|store| store.setting(LOOKED)));
            let last = last.await.and_then(Result::ok).flatten();
            let last = last.and_then(|at| at.parse::<u64>().ok()).unwrap_or(0);
            let since = Duration::from_secs(now().saturating_sub(last));
            if since >= DAY {
                cx.update(|cx| {
                    if matches!(cx.global::<Update>().stage, Stage::Unasked | Stage::Newest) {
                        ask(false, cx);
                    }
                });
            }
            let rest = DAY.checked_sub(since).unwrap_or(DAY);
            cx.background_executor().timer(rest).await;
        }
    })
}

fn set(cx: &mut App, change: impl FnOnce(&mut Update)) {
    cx.update_global::<Update, _>(|update, _| change(update));
    // What is said of it is decided as it is drawn, in every window.
    cx.refresh_windows();
}

/// Moves on, if `asked` is still what is waited for.
fn settle(asked: u64, stage: Stage, cx: &mut App) -> bool {
    let waited = cx.global::<Update>().asked == asked;
    if waited {
        set(cx, |update| update.stage = stage);
        windows::refresh_menus(cx);
    }
    waited
}

/// Goes on to `stage`, and gives what its answer is known by.
fn begin(stage: Stage, cx: &mut App) -> u64 {
    set(cx, |update| {
        update.asked += 1;
        update.stage = stage;
    });
    cx.global::<Update>().asked
}

/// Check for Updates…: shows About, and looks unless one is known.
pub fn check(cx: &mut App) {
    windows::show_settings(crate::settings::Page::Licences, cx);
    let known = matches!(
        cx.global::<Update>().stage,
        Stage::Looking | Stage::Out | Stage::Getting { .. } | Stage::Checking | Stage::Ready(_)
    );
    if !known {
        ask(true, cx);
    }
}

/// Asks GitHub what is out. What goes wrong is said only to who `pressed`.
fn ask(pressed: bool, cx: &mut App) {
    let Ok(version) = running().parse::<Version>() else {
        return;
    };
    let asked = begin(Stage::Looking, cx);
    let looking = cx.global::<Io>().spawn(async move {
        let out = newest(version).await?;
        // Looks at the disk, so not on the thread the connections are on.
        let place = tokio::task::spawn_blocking(Place::here).await.ok();
        Ok::<_, sequelizer_update::Error>((out, place))
    });
    cx.spawn(async move |cx| {
        let found = looking.await;
        cx.update(|cx| {
            let stage = match found {
                Ok(Ok((out, place))) => {
                    cx.global::<Local>().send(|store| {
                        // Not kept, it looks once more than it had to.
                        store.set_setting(LOOKED, &now().to_string()).ok();
                    });
                    let stage = out.as_ref().map_or(Stage::Newest, |_| Stage::Out);
                    set(cx, |update| {
                        update.out = out;
                        update.place = place.map(|place| place.map_err(|why| said(&why)));
                    });
                    stage
                }
                Ok(Err(why)) if pressed => Stage::Failed(said(&why)),
                // The thread ended: the app is quitting.
                Ok(Err(_)) | Err(_) => Stage::Unasked,
            };
            settle(asked, stage, cx);
        });
    })
    .detach();
}

fn said(why: &sequelizer_update::Error) -> SharedString {
    why.to_string().into()
}

/// Downloads the one that is out, checks it, and lays it beside the app.
fn get(cx: &mut App) {
    let update = cx.global::<Update>();
    let (Some(release), Some(Ok(place))) = (&update.out, &update.place) else {
        return;
    };
    // Copies for the threads that fetch it and lay it down.
    let (release, place) = (release.clone(), place.clone());
    let version = release.version;
    let folder = std::env::temp_dir().join(format!("sequelizer-update-{}", std::process::id()));
    let (told, mut heard) = watch::channel(0);
    let image = fetched(release, folder.clone(), told, cx); // the folder is cleared here
    let stop = image.abort_handle();
    let asked = begin(Stage::Getting { here: 0, stop }, cx);
    cx.spawn(async move |cx| {
        // Ends as the download does, which holds the other end.
        while heard.changed().await.is_ok() {
            let bytes = *heard.borrow_and_update();
            cx.update(|cx| {
                set(cx, |update| {
                    if let Stage::Getting { here, .. } = &mut update.stage
                        && update.asked == asked
                    {
                        *here = bytes;
                    }
                });
            });
            cx.background_executor().timer(DRAWN).await;
        }
        let image = image.await;
        let laying = cx.update(|cx| {
            let image = match image {
                Ok(Ok(image)) => image,
                Ok(Err(why)) => {
                    settle(asked, Stage::Failed(said(&why)), cx);
                    return None;
                }
                Err(_) => return None, // stopped, or the app is quitting
            };
            settle(asked, Stage::Checking, cx).then(|| {
                cx.global::<Io>()
                    .blocking(move || place.lay(&image, version))
            })
        });
        let laid = match laying {
            Some(laying) => laying.await.ok(),
            None => None,
        };
        cx.update(|cx| {
            // What is left of it is in the Mac's own folder for such things.
            drop(
                cx.global::<Io>()
                    .blocking(|| std::fs::remove_dir_all(folder).ok()),
            );
            match laid {
                Some(Ok(laid)) => settle(asked, Stage::Ready(laid), cx),
                Some(Err(why)) => settle(asked, Stage::Failed(said(&why)), cx),
                None => false,
            };
        });
    })
    .detach();
}

fn fetched(
    release: Release,
    folder: PathBuf,
    told: watch::Sender<u64>,
    cx: &App,
) -> tokio::task::JoinHandle<sequelizer_update::Result<PathBuf>> {
    cx.global::<Io>().spawn(async move {
        // Where it can't be made, the download says why.
        tokio::task::spawn_blocking({
            let folder = folder.clone(); // the download writes into it next
            move || std::fs::create_dir_all(folder)
        })
        .await
        .ok();
        release
            .download(&folder, |here| {
                told.send_replace(here);
            })
            .await
    })
}

fn stop(cx: &mut App) {
    if let Stage::Getting { stop, .. } = &cx.global::<Update>().stage {
        stop.abort();
        begin(Stage::Out, cx);
    }
}

/// Quits as ⌘Q does, asking where something would be lost, puts the new
/// one in place and opens it.
fn reopen(cx: &mut App) {
    windows::leave(cx, |cx| {
        let Stage::Ready(laid) = &cx.global::<Update>().stage else {
            windows::stay(cx);
            return;
        };
        let app = laid.app().to_owned(); // opened once this one is gone
        match laid.swap() {
            Ok(()) => {
                set(cx, |update| update.stage = Stage::Unasked);
                cx.set_restart_path(app);
                cx.restart();
            }
            Err(why) => {
                windows::stay(cx);
                begin(Stage::Failed(said(&why)), cx);
            }
        }
    });
}

/// The app is quitting: one that is ready takes its place, so it is what
/// opens next time.
pub fn finish(cx: &mut App) {
    cx.update_global::<Update, _>(|update, _| {
        if let Stage::Ready(laid) = std::mem::replace(&mut update.stage, Stage::Unasked) {
            // This one stays where the new one can't go; nobody is left to tell.
            laid.swap().ok();
        }
    });
}

fn turn_daily(on: bool, cx: &mut App) {
    // The one before, if any, ends as it is let go.
    let daily = on.then(|| look_each_day(Duration::ZERO, cx));
    set(cx, |update| update.daily = daily);
    cx.global::<Local>().send(move |store| {
        let kept = if on {
            store.set_setting(DAILY, "on")
        } else {
            store.forget_setting(DAILY)
        };
        // Not kept, it is as it was the next time the app opens, and the
        // store's own trouble is said on Connections.
        kept.ok();
    });
}

/// What the app's menu calls it.
pub fn menu_name(cx: &App) -> SharedString {
    known(cx).map_or_else(
        || "Check for Updates…".into(),
        |release| format!("Update to {}…", release.version).into(),
    )
}

/// The newer one that is out, until this one is it.
fn known(cx: &App) -> Option<&Release> {
    let update = cx.try_global::<Update>()?;
    let is_out = !matches!(update.stage, Stage::Newest);
    update.out.as_ref().filter(|_| is_out)
}

/// What Connections says while a newer one is out, pressed for About.
pub fn notice(palette: &Palette, cx: &App) -> Option<gpui::Stateful<Div>> {
    let release = known(cx)?;
    let ready = matches!(cx.global::<Update>().stage, Stage::Ready(_));
    let is = if ready { "ready" } else { "out" };
    Some(
        div()
            .id("update-notice")
            .debug_selector(|| "update-notice".to_owned())
            .h(px(32.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(S2))
            .px(px(S3))
            .rounded(px(RADIUS))
            .small()
            .cursor_pointer()
            .hover(|s| s.bg(rgb(palette.hover_side)))
            .child(icon(Icon::ArrowUp, 14., palette.accent))
            .child(
                div()
                    .flex_1()
                    .medium()
                    .child(format!("Sequelizer {} is {is}", release.version)),
            )
            .on_click(|_, _, cx| check(cx)),
    )
}

type Press = (&'static str, Kind, fn(&mut App));

/// What a row says, what its button does, and whether that is the thing to
/// do next.
struct Says {
    name: SharedString,
    about: SharedString,
    press: Option<Press>,
}

fn says(update: &Update) -> Says {
    let version = update.out.as_ref().map(|release| release.version);
    let named = |what: &str| -> SharedString {
        version.map_or_else(|| what.to_owned().into(), |v| format!("{v} {what}").into())
    };
    let size = update.out.as_ref().map_or(0, |release| release.size);
    let is = |name, about: SharedString, press| Says { name, about, press };
    let again: fn(&mut App) = |cx| ask(true, cx);
    match &update.stage {
        Stage::Unasked => is(
            "Updates".into(),
            "Looks on GitHub for a newer version".into(),
            Some(("Check now", Kind::Quiet, again)),
        ),
        Stage::Looking => is("Looking…".into(), "".into(), None),
        Stage::Newest => is(
            "This is the newest version".into(),
            "".into(),
            Some(("Check again", Kind::Quiet, again)),
        ),
        Stage::Out => match &update.place {
            Some(Err(why)) => is(named("is out"), why.clone(), None), // shared text
            _ => is(
                named("is out"),
                format!(
                    "{} to download. Everything you have stays",
                    units::bytes(size)
                )
                .into(),
                Some(("Update", Kind::Primary, get)),
            ),
        },
        Stage::Getting { here, .. } => is(
            named("is on its way"),
            format!("{} of {}", units::bytes(*here), units::bytes(size)).into(),
            Some(("Stop", Kind::Quiet, stop)),
        ),
        Stage::Checking => is(named("is here"), "Checking that it’s ours…".into(), None),
        Stage::Ready(_) => is(
            named("is ready"),
            "Reopen now, or it’s there the next time you open Sequelizer".into(),
            Some(("Reopen now", Kind::Primary, reopen)),
        ),
        Stage::Failed(why) => is(
            "That didn’t work".into(),
            why.clone(), // shared text
            Some(("Try again", Kind::Quiet, again)),
        ),
    }
}

/// About's two rows: where an update is, and whether to look each day.
pub fn rows<V: 'static>(palette: &Palette, cx: &gpui::Context<V>) -> Option<Div> {
    let update = cx.try_global::<Update>()?;
    let Says { name, about, press } = says(update);
    let muted = |words: SharedString| {
        div()
            .flex_1()
            .min_w_0()
            .small()
            .text_color(rgb(palette.muted))
            .child(words)
    };
    let page = update
        .out
        .as_ref()
        .filter(|_| !matches!(update.stage, Stage::Newest));
    // Opened as it is pressed, long after this is drawn.
    let page = page.map(|release| SharedString::from(release.page.to_string()));
    let first = row(palette)
        .border_t_0()
        .debug_selector(|| "update-row".to_owned())
        .child(icon(Icon::Download, ICON, palette.muted))
        .child(div().flex_none().medium().child(name))
        .child(muted(about))
        .children(page.map(|page| {
            Button::new("update-page", "What’s in it")
                .kind(Kind::Quiet)
                .render(palette)
                .on_click(move |_, _, cx| cx.open_url(&page))
        }))
        .when_some(press, |d, (label, kind, does)| {
            d.child(
                Button::new("update-press", label)
                    .kind(kind)
                    .render(palette)
                    .debug_selector(|| "update-press".to_owned())
                    .on_click(move |_, _, cx| does(cx)),
            )
        });
    let second = row(palette)
        .child(icon(Icon::Calendar, ICON, palette.muted))
        .child(div().flex_none().medium().child("Look once a day"))
        .child(muted("Only asks GitHub for the list of versions".into()))
        .child(segmented(
            palette,
            "update-daily",
            ON_OFF,
            update.daily.is_some(),
            cx,
            |_, on, _, cx| turn_daily(on, cx),
        ));
    Some(
        sheet(palette)
            .flex_none()
            .w_full()
            .max_w(px(WIDE))
            .child(first)
            .child(second),
    )
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::ai_switch;
    use crate::settings::{Page, Settings};

    fn kept(cx: &mut gpui::VisualTestContext) -> bool {
        let asked = cx.update(|_, cx| {
            let (told, heard) = std::sync::mpsc::channel();
            cx.global::<Local>().send(move |store| {
                told.send(store.setting(DAILY).unwrap().is_some()).unwrap();
            });
            heard
        });
        asked.recv_timeout(Duration::from_secs(5)).unwrap()
    }

    /// Nothing is looked for by itself until the person turns that on; it
    /// is kept, and it ends as they turn it off.
    #[gpui::test]
    fn it_looks_by_itself_only_where_asked_to(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            cx.set_global(Io::start().unwrap());
            cx.set_global(Local::start(None).unwrap());
            ai_switch::start(cx);
            start(cx);
            // As if it had looked just now, so nothing is asked of GitHub.
            cx.global::<Local>().send(|store| {
                store.set_setting(LOOKED, &now().to_string()).unwrap();
            });
        });
        let (_, cx) = cx.add_window_view(|window, cx| Settings::new(Page::Licences, window, cx));
        let deadline = Instant::now() + Duration::from_secs(5);
        while cx.debug_bounds("update-press").is_none() {
            assert!(Instant::now() < deadline);
            cx.run_until_parked();
        }
        let daily =
            |cx: &gpui::VisualTestContext| cx.read(|cx| cx.global::<Update>().daily.is_some());
        assert!(!daily(cx) && !kept(cx));
        for (press, on) in [("update-daily-0", true), ("update-daily-1", false)] {
            let at = cx.debug_bounds(press).expect(press).center();
            cx.simulate_click(at, gpui::Modifiers::none());
            cx.run_until_parked();
            assert_eq!((daily(cx), kept(cx)), (on, on));
        }
        assert!(cx.read(|cx| matches!(cx.global::<Update>().stage, Stage::Unasked)));
    }

    #[test]
    fn a_failure_is_said_with_a_way_on() {
        let says = says(&Update {
            stage: Stage::Failed(said(&sequelizer_update::Error::NotOurs)),
            out: None,
            place: None,
            daily: None,
            asked: 0,
        });
        assert!(says.about.contains("isn’t signed"));
        assert_eq!(says.press.map(|(label, ..)| label), Some("Try again"));
    }
}
