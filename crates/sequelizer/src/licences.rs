//! Settings › About: the app's own mark and version, and the notices of everything the app ships that others
//! made: the fonts, the icons and every open-source crate compiled in, each
//! by name with its licence, searched, and pressed to be read.
//!
//! The text is `assets/licences.txt`, written by `scripts/licences.py` from
//! the app's dependency graph; `licences_are_current` holds it to
//! `Cargo.lock`. It is compiled in and read into its parts only when the
//! page opens; the page draws only the lines in view.

use std::collections::HashMap;
use std::ops::Range;

use gpui::{
    Context, Div, Entity, IntoElement, ParentElement as _, Render, ScrollStrategy, Styled,
    Subscription, UniformListScrollHandle, Window, div, prelude::*, px, rgb, uniform_list,
};

use crate::assets::Icon;
use crate::field::{FieldEvent, TextField};
use crate::settings::{WIDE, sheet, title};
use crate::theme::size::{CARD_ROW, PAGE, S2, S3, S4};
use crate::theme::ty::{LH_SMALL, Type as _};
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, mark};

/// The notices of this platform's build, as `scripts/licences.py` wrote them.
#[cfg(not(windows))]
const TEXT: &str = include_str!("../assets/licences.txt");
#[cfg(windows)]
const TEXT: &str = include_str!("../assets/licences-windows.txt");

/// As wide as the script draws the lines over and under a part's name.
const RULE: usize = 72;

/// One thing the app ships: its name, its licence, and where in the text
/// its notices are.
#[derive(Debug)]
struct Notice {
    name: &'static str,
    licence: &'static str,
    parts: Vec<Range<usize>>,
}

/// Each part of `lines`: its name, and the lines under it.
fn parts(lines: &[&'static str]) -> Vec<(&'static str, Range<usize>)> {
    let rule = |line: &&str| line.len() == RULE && line.bytes().all(|b| b == b'=');
    let mut found: Vec<(&'static str, Range<usize>)> = Vec::new();
    for (at, window) in lines.windows(3).enumerate() {
        if let [over, name, under] = window
            && rule(over)
            && rule(under)
        {
            if let Some((_, before)) = found.last_mut() {
                before.end = at;
            }
            found.push((name, at + 3..lines.len()));
        }
    }
    found
}

/// Everything the text names, in its order: what the app bundles first,
/// then each crate with every licence text that covers it.
fn notices(lines: &[&'static str]) -> Vec<Notice> {
    let mut all: Vec<Notice> = Vec::new();
    let mut by_name: HashMap<&'static str, usize> = HashMap::new();
    for (title, range) in parts(lines) {
        let under = lines.get(range.clone()).unwrap_or_default(); // walked, and kept
        if title.starts_with("Crates (") {
            for line in under.iter().filter(|line| !line.starts_with(' ')) {
                if let Some((name, rest)) = line.split_once(": ") {
                    by_name.insert(name, all.len());
                    let licence = rest.split_once("  ").map_or(rest, |(licence, _)| licence);
                    all.push(Notice {
                        name,
                        licence,
                        parts: Vec::new(),
                    });
                }
            }
        } else if let Some((name, licence)) = title.split_once(": ") {
            all.push(Notice {
                name,
                licence,
                parts: vec![range],
            });
        } else if title.starts_with("Used by ") {
            covered(under, range.start, &by_name, &mut all);
        } else {
            // Those that ship no licence file: what the part says of them,
            // then their own line, "anes 0.1.6 (MIT)".
            let says = range.start - 2..range.start - 1;
            for (at, line) in under.iter().enumerate() {
                let name = line.split_once(" (").map_or(*line, |(name, _)| name);
                if let Some(notice) = by_name.get(name).and_then(|i| all.get_mut(*i)) {
                    let own = range.start + at;
                    // Kept by each: a range of two numbers.
                    notice.parts.extend([says.clone(), own..own + 1]);
                }
            }
        }
    }
    all
}

/// Gives each crate listed at the top of a licence text that text, with
/// its own line of the list, which names who holds its copyright.
fn covered(
    under: &[&'static str],
    start: usize,
    by_name: &HashMap<&'static str, usize>,
    all: &mut [Notice],
) {
    let from = under.iter().take_while(|line| line.is_empty()).count();
    let listed = under
        .iter()
        .skip(from)
        .take_while(|l| !l.is_empty())
        .count();
    let text = start + from + listed..start + under.len();
    let list = from..from + listed;
    let mut at = list.start;
    while at < list.end {
        let more = |i: usize| i < list.end && under.get(i).is_some_and(|l| l.starts_with(' '));
        let end = (at + 1..list.end).find(|i| !more(*i)).unwrap_or(list.end);
        let line = under.get(at).copied().unwrap_or_default();
        let name = line.split_once(": ").map_or(line, |(name, _)| name);
        if let Some(notice) = by_name.get(name).and_then(|i| all.get_mut(*i)) {
            // Its list line, and the text both of them point into.
            notice.parts.push(start + at..start + end);
            notice.parts.push(text.clone());
        }
        at = end;
    }
}

pub struct Licences {
    lines: Vec<&'static str>,
    notices: Vec<Notice>,
    search: Entity<TextField>,
    /// The notices the search leaves, by their place.
    shown: Vec<usize>,
    /// The one being read, with its lines.
    reading: Option<(usize, Vec<&'static str>)>,
    scroll: UniformListScrollHandle,
    _search: Subscription,
}

impl Licences {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let lines: Vec<&'static str> = TEXT.lines().collect();
        let notices = notices(&lines);
        let search = cx.new(|cx| TextField::new("", cx).with_placeholder("Search licences"));
        let events = cx.subscribe(&search, |view, _, event: &FieldEvent, cx| {
            if matches!(event, FieldEvent::Changed) {
                view.find(cx);
            }
        });
        Self {
            shown: (0..notices.len()).collect(),
            lines,
            notices,
            search,
            reading: None,
            scroll: UniformListScrollHandle::new(),
            _search: events,
        }
    }

    fn find(&mut self, cx: &mut Context<Self>) {
        let wanted = self.search.read(cx).text().trim().to_lowercase();
        let has = |text: &str| text.to_lowercase().contains(&wanted);
        let of = self.notices.iter().enumerate();
        self.shown = of
            .filter(|(_, notice)| has(notice.name) || has(notice.licence))
            .map(|(at, _)| at)
            .collect();
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn read(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some(notice) = self.notices.get(at) else {
            return;
        };
        let parts = notice.parts.iter().filter_map(|part| {
            self.lines.get(
                part.clone(), // a range of two numbers
            )
        });
        self.reading = Some((at, parts.flatten().copied().collect()));
        cx.notify();
    }

    /// The names in view.
    fn rows(
        &self,
        range: Range<usize>,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let shown = self.shown.get(range).unwrap_or_default().iter();
        shown
            .filter_map(|at| Some((*at, self.notices.get(*at)?)))
            .map(|(at, notice)| {
                div()
                    .id(at)
                    .debug_selector(move || format!("licence-{at}"))
                    .w_full()
                    .h(px(CARD_ROW))
                    .px(px(S4))
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .border_b_1()
                    .border_color(rgb(palette.line))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(palette.hover)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .medium()
                            .child(notice.name),
                    )
                    .child(
                        div()
                            .flex_none()
                            .max_w(px(WIDE / 2.))
                            .truncate()
                            .small()
                            .text_color(rgb(palette.muted))
                            .child(notice.licence),
                    )
                    .on_click(cx.listener(move |view, _, _, cx| view.read(at, cx)))
                    .into_any_element()
            })
            .collect()
    }

    fn text(&self, range: Range<usize>, palette: &Palette) -> Vec<Div> {
        let lines = self.reading.as_ref().map_or(&[][..], |(_, lines)| lines);
        let line = |line: &&'static str| {
            div()
                .h(px(LH_SMALL))
                .px(px(S4))
                .small()
                .mono()
                .text_color(rgb(palette.work_text))
                .whitespace_nowrap()
                .child(*line)
        };
        lines
            .get(range)
            .unwrap_or_default()
            .iter()
            .map(line)
            .collect()
    }
}

impl Render for Licences {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette: &Palette = theme::palette(cx);
        let view = cx.entity();
        let page = div()
            .size_full()
            .px(px(PAGE))
            .pb(px(PAGE))
            .flex()
            .flex_col()
            .gap(px(S3));
        let reading = self.reading.as_ref();
        let reading = reading.and_then(|(at, lines)| Some((self.notices.get(*at)?, lines.len())));
        let Some((notice, lines)) = reading else {
            let list = uniform_list("licences", self.shown.len(), move |range, _, cx| {
                view.update(cx, |view, cx| view.rows(range, theme::palette(cx), cx))
            })
            .track_scroll(&self.scroll);
            let said = "The open source Sequelizer is built with. Press one to read its notice.";
            return page
                .child(about(palette))
                .children(crate::update::rows(palette, cx))
                .child(title(palette, "Licences", said))
                // An entity handle is a cheap reference.
                .child(div().w(px(LIST_SEARCH)).child(self.search.clone()))
                .child(if self.shown.is_empty() {
                    div()
                        .py(px(S2))
                        .text_color(rgb(palette.muted))
                        .child("Nothing here is called that.")
                } else {
                    sheet(palette)
                        .max_w(px(WIDE))
                        .flex_1()
                        .min_h_0()
                        .child(list.size_full())
                });
        };
        let list = uniform_list("licence-text", lines, move |range, _, cx| {
            view.read(cx).text(range, theme::palette(cx))
        });
        page.child(
            div().pt(px(S3)).mb(px(-S4)).flex().child(
                Button::new("licences-back", "Licences")
                    .kind(Kind::Quiet)
                    .icon(Icon::ChevronLeft)
                    .small()
                    .render(palette)
                    .debug_selector(|| "licences-back".to_owned())
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.reading = None;
                        cx.notify();
                    })),
            ),
        )
        .child(title(palette, notice.name, notice.licence))
        .child(
            sheet(palette)
                .max_w(px(WIDE))
                .flex_1()
                .min_h_0()
                .py(px(S3))
                .child(list.size_full()),
        )
    }
}

/// The app itself: its mark, name and version.
fn about(palette: &Palette) -> Div {
    div()
        .pt(px(S4))
        .flex()
        .items_center()
        .gap(px(S3))
        .child(mark(48., palette))
        .child(
            div().child(div().title().child("Sequelizer")).child(
                div()
                    .text_color(rgb(palette.muted))
                    .child(concat!("Version ", env!("CARGO_PKG_VERSION"))),
            ),
        )
}

/// The search's width: a crate's name is short.
const LIST_SEARCH: f32 = 280.;

#[cfg(test)]
mod tests {
    use super::*;

    /// What the app bundles is named, with its licence.
    #[test]
    fn the_fonts_icons_and_gpui_are_named() {
        for needle in [
            "Inter (font): SIL Open Font License 1.1",
            "JetBrains Mono (font): SIL Open Font License 1.1",
            "Phosphor Icons (icons): MIT",
            "gpui-pre 0.3.16: Apache-2.0",
            "Copyright (c) 2023 Phosphor Icons",
        ] {
            assert!(TEXT.contains(needle), "{needle}");
        }
    }

    /// Everything the text names is on the page and leads to a notice, and
    /// nothing in the text is left out of it.
    #[test]
    fn every_notice_is_listed_and_can_be_read() {
        let lines: Vec<&str> = TEXT.lines().collect();
        let all = notices(&lines);
        assert_eq!(all[0].name, "Inter (font)");
        assert_eq!(all[2].licence, "MIT");
        assert!(all[3].name.starts_with("DuckDB "));
        for notice in &all {
            let read: usize = notice.parts.iter().map(ExactSizeIterator::len).sum();
            assert!(read > 0, "{} has no notice", notice.name);
            assert!(!notice.licence.is_empty(), "{}", notice.name);
        }
        let named = parts(&lines);
        let crates = named.iter().find_map(|(title, _)| {
            title
                .strip_prefix("Crates (")?
                .strip_suffix(')')?
                .parse()
                .ok()
        });
        // The rest are what the app bundles.
        assert_eq!(crates, Some(all.len() - 4));
        for (title, range) in named.iter().filter(|(t, _)| !t.starts_with("Crates")) {
            let last = range.end - 1;
            if !title.starts_with("Used by") && !title.contains("): ") {
                continue; // a list of names, each checked above
            }
            assert!(
                all.iter()
                    .flat_map(|n| &n.parts)
                    .any(|part| part.contains(&last)),
                "{title} at line {} belongs to nothing",
                range.start
            );
        }
        let adler = all.iter().find(|n| n.name.starts_with("adler2 ")).unwrap();
        let own = adler.parts.iter().filter_map(|part| lines.get(part.start));
        assert!(own.into_iter().any(|line| line.contains("Jonas Schievink")));
    }

    /// The bundled text is what `scripts/licences.py` writes from today's
    /// `Cargo.lock`: run the script after a dependency change.
    #[test]
    fn licences_are_current() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let checked = std::process::Command::new("python3")
            .arg("scripts/licences.py")
            .arg("--check")
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(
            checked.status.success(),
            "{}{}",
            String::from_utf8_lossy(&checked.stdout),
            String::from_utf8_lossy(&checked.stderr)
        );
    }
}
