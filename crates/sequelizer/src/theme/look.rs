//! Light, dark, or as the computer is: the one choice a person makes, kept
//! in Sequelizer's own file, and the look it comes to now. Every view reads
//! the look as it draws; no view keeps its own, so two windows can't
//! disagree.

use std::time::Duration;

use gpui::{App, BorrowAppContext as _, Global, SharedString, WindowAppearance};

use super::{Appearance, Palette};
use crate::local::Local;

/// Where the choice is kept.
const KEY: &str = "look";

/// How long starting waits for the choice, so that the first window is
/// drawn in it. The file opens while the fonts load, so the answer is
/// nearly always there at once; a slower one is followed when it comes.
const WAIT: Duration = Duration::from_millis(60);

/// What a person picks in Settings. Light until they do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Choice {
    #[default]
    Light,
    Dark,
    /// As the computer is, now and as it changes.
    System,
}

impl Choice {
    const fn key(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
            Self::System => "system",
        }
    }

    /// Reads [`Self::key`]; anything else is no choice.
    fn read(key: &str) -> Option<Self> {
        [Self::Light, Self::Dark, Self::System]
            .into_iter()
            .find(|choice| choice.key() == key)
    }
}

/// The app's look: what was picked, and what that is now.
#[derive(Default)]
struct Look {
    picked: Choice,
    now: Appearance,
    /// Why the last pick wasn't kept.
    trouble: Option<SharedString>,
    /// Picks so far: only the newest one's answer counts.
    picks: u64,
}

impl Global for Look {}

/// The look now: light until one is set.
pub fn look(cx: &App) -> Appearance {
    cx.try_global::<Look>()
        .map_or_else(Appearance::default, |look| look.now)
}

/// The colours to draw with now.
pub fn palette(cx: &App) -> &'static Palette {
    look(cx).palette()
}

/// What was picked.
pub fn choice(cx: &App) -> Choice {
    cx.try_global::<Look>()
        .map_or_else(Choice::default, |look| look.picked)
}

/// Why the last pick wasn't kept, if it wasn't.
pub fn trouble(cx: &App) -> Option<SharedString> {
    // A cheap reference to the text.
    cx.try_global::<Look>()?.trouble.clone()
}

const fn of_system(system: WindowAppearance) -> Appearance {
    match system {
        WindowAppearance::Light | WindowAppearance::VibrantLight => Appearance::Light,
        WindowAppearance::Dark | WindowAppearance::VibrantDark => Appearance::Dark,
    }
}

/// Reads the choice and takes it on, before any window opens.
/// `SEQUELIZER_DEV_DARK` starts in dark instead, for screenshots.
pub fn start(cx: &mut App) {
    cx.set_global(Look::default());
    if crate::switches::var_os("SEQUELIZER_DEV_DARK").is_some() {
        take(Choice::Dark, cx);
        return;
    }
    let reading = cx
        .global::<Local>()
        .ask(|store| store.setting(KEY).ok().flatten());
    let kept = |read: Option<Option<Box<str>>>| Choice::read(&read.flatten()?);
    match cx.foreground_executor().block_with_timeout(WAIT, reading) {
        Ok(read) => {
            if let Some(choice) = kept(read) {
                take(choice, cx);
            }
        }
        Err(late) => cx
            .spawn(async move |cx| {
                let read = late.await;
                cx.update(|cx| {
                    // A person who has picked since is not overruled.
                    if let Some(choice) = kept(read)
                        && cx.global::<Look>().picks == 0
                    {
                        take(choice, cx);
                    }
                });
            })
            .detach(),
    }
}

/// Draws every window as `choice` says. The windows' own edges, which the
/// system draws, go with them.
fn take(choice: Choice, cx: &mut App) {
    cx.set_window_appearance(match choice {
        Choice::Light => Some(WindowAppearance::Light),
        Choice::Dark => Some(WindowAppearance::Dark),
        Choice::System => None,
    });
    let now = match choice {
        Choice::Light => Appearance::Light,
        Choice::Dark => Appearance::Dark,
        Choice::System => of_system(cx.window_appearance()),
    };
    cx.update_default_global::<Look, _>(|look, _| {
        look.picked = choice;
        look.now = now;
    });
    cx.refresh_windows();
}

/// The person picks `choice`: every window follows at once, and it is kept.
pub fn choose(choice: Choice, cx: &mut App) {
    take(choice, cx);
    let asked = cx.update_global::<Look, _>(|look, _| {
        look.picks += 1;
        look.picks
    });
    let keeping = cx
        .global::<Local>()
        .ask(move |store| store.set_setting(KEY, choice.key()));
    cx.spawn(async move |cx| {
        let kept = keeping.await;
        cx.update(|cx| {
            cx.update_global::<Look, _>(|look, _| {
                if look.picks == asked {
                    look.trouble = match kept {
                        Some(Ok(())) => None,
                        Some(Err(error)) => Some(format!("Not kept: {error}").into()),
                        None => {
                            Some("Not kept: Sequelizer\u{2019}s own file isn\u{2019}t open.".into())
                        }
                    };
                }
            });
            cx.refresh_windows();
        });
    })
    .detach();
}

/// Light to dark, or back, from what is shown now.
pub fn toggle(cx: &mut App) {
    choose(
        match look(cx) {
            Appearance::Light => Choice::Dark,
            Appearance::Dark => Choice::Light,
        },
        cx,
    );
}

/// The computer went light or dark, as a window tells it: followed where
/// that is what was picked.
pub fn follow(system: WindowAppearance, cx: &mut App) {
    let now = of_system(system);
    if choice(cx) == Choice::System && look(cx) != now {
        cx.update_global::<Look, _>(|look, _| look.now = now);
        cx.refresh_windows();
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use gpui::{Context, Empty, IntoElement, Render, TestAppContext, Window};

    use super::super::{DARK, LIGHT};
    use super::*;

    /// Draws nothing but notes the page colour it was drawn with.
    struct Page(u32);

    impl Render for Page {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.0 = palette(cx).page;
            Empty
        }
    }

    #[gpui::test]
    fn every_window_follows_the_look(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| cx.set_global(Local::start(None).unwrap()));
        let windows = [(); 2].map(|()| cx.add_window(|_, _| Page(0)));
        for (choice, page) in [
            (Choice::Dark, DARK.page),
            (Choice::Light, LIGHT.page),
            // The test's own system is light.
            (Choice::System, LIGHT.page),
        ] {
            cx.update(|cx| choose(choice, cx));
            cx.run_until_parked();
            for window in windows {
                assert_eq!(window.read_with(cx, |view, _| view.0).unwrap(), page);
            }
        }
    }

    #[gpui::test]
    fn the_computer_is_followed_only_when_picked(cx: &TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            cx.set_global(Local::start(None).unwrap());
            follow(WindowAppearance::Dark, cx);
            assert_eq!(look(cx), Appearance::Light, "nothing was picked");

            choose(Choice::System, cx);
            follow(WindowAppearance::Dark, cx);
            assert_eq!(look(cx), Appearance::Dark);
            follow(WindowAppearance::VibrantLight, cx);
            assert_eq!(look(cx), Appearance::Light);

            choose(Choice::Light, cx);
            follow(WindowAppearance::Dark, cx);
            assert_eq!(look(cx), Appearance::Light, "light was picked");
        });
    }

    /// Switching while following the computer picks the other one for good:
    /// going on following would undo it at the next sunset.
    #[gpui::test]
    fn switching_picks_the_other_one(cx: &TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            cx.set_global(Local::start(None).unwrap());
            choose(Choice::System, cx);
            follow(WindowAppearance::Dark, cx);
            toggle(cx);
            assert_eq!(choice(cx), Choice::Light);
            toggle(cx);
            assert_eq!(choice(cx), Choice::Dark);
        });
    }

    fn opened(path: &Path, cx: &TestAppContext) -> Choice {
        cx.update(|cx| {
            // The path's own copy: the store's thread keeps it.
            cx.set_global(Local::start(Some(path.to_owned())).unwrap());
            start(cx);
            choice(cx)
        })
    }

    /// The pick was lost with the app: it opened in light every time.
    #[gpui::test]
    fn the_pick_is_there_when_the_app_opens_again(cx: &TestAppContext) {
        cx.executor().allow_parking();
        let folder = std::env::temp_dir().join(format!("sequelizer-look-{}", std::process::id()));
        let path = folder.join("sequelizer.db");
        let end = |cx: &TestAppContext| {
            cx.update(|cx| cx.update_global::<Local, _>(|local, _| local.stop()));
        };
        opened(&path, cx);
        cx.update(|cx| {
            assert_eq!(choice(cx), Choice::Light, "until one is picked");
            choose(Choice::Dark, cx);
        });
        end(cx);
        opened(&path, cx);
        // A slow file answers after the wait.
        cx.foreground_executor()
            .block_on(cx.read(|cx| cx.global::<Local>().ask(|_| ())));
        cx.run_until_parked();
        assert_eq!(cx.read(choice), Choice::Dark);
        assert_eq!(cx.read(look), Appearance::Dark);
        end(cx);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_choice_is_read_as_it_was_written() {
        for choice in [Choice::Light, Choice::Dark, Choice::System] {
            assert_eq!(Choice::read(choice.key()), Some(choice));
        }
        assert_eq!(Choice::read("sepia"), None);
    }
}
