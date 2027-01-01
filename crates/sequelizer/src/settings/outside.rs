//! Settings › General › Other AI apps: whether Claude Code, Codex or
//! Cursor may ask through Sequelizer, how one is set up, what each saved
//! connection shares with them, and what they asked.

use std::time::{Duration, SystemTime};

use gpui::{
    AnyElement, ClipboardItem, Context, Div, IntoElement, ParentElement, SharedString, Styled, div,
    prelude::*, px, rgb,
};
use sequelizer_engine::Sharing;
use sequelizer_engine::json::quoted;
use sequelizer_store::{AskedOutside, SavedConnection};

use super::access::{Change, Conn, environment_cell};
use super::general::{ON_OFF, said_row};
use super::{Page, Saved, Settings, ago, note, row, sheet, title};
use crate::ai_switch;
use crate::assets::Icon;
use crate::connect::engine_mark;
use crate::local::Local;
use crate::outside::Outside;
use crate::theme::Palette;
use crate::theme::size::{RADIUS, S2, S3, S4, TIGHT};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, dot, segmented};
use crate::units;
use crate::windows::{self, Place, Then};

/// How many of the newest questions are listed.
const LISTED: u32 = 200;

/// The app being set up: each takes its own words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum App {
    #[default]
    ClaudeCode,
    Codex,
    Cursor,
    Another,
}

impl App {
    const ALL: [(Self, &'static str, Option<u32>); 4] = [
        (Self::ClaudeCode, "Claude Code", None),
        (Self::Codex, "Codex", None),
        (Self::Cursor, "Cursor", None),
        (Self::Another, "Another", None),
    ];

    /// What it is given to start Sequelizer's helper at `program`.
    fn given(self, program: &str) -> String {
        match self {
            Self::ClaudeCode => format!(
                "claude mcp add --scope user sequelizer -- {} mcp",
                in_shell(program)
            ),
            Self::Codex => format!("codex mcp add sequelizer -- {} mcp", in_shell(program)),
            Self::Cursor | Self::Another => format!(
                "{{ \"mcpServers\": {{ \"sequelizer\": {{ \"command\": {}, \"args\": [\"mcp\"] }} }} }}",
                quoted(program)
            ),
        }
    }

    const fn where_it_goes(self) -> &'static str {
        match self {
            Self::ClaudeCode | Self::Codex => "Paste it in Terminal once.",
            Self::Cursor => "Put it in the file .cursor/mcp.json in your home folder.",
            Self::Another => "Most apps take this in their settings for MCP servers.",
        }
    }
}

/// `program` as a shell takes it, quoted only where it must be.
fn in_shell(program: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+".contains(c);
    if program.chars().all(plain) {
        program.to_owned()
    } else {
        format!("'{}'", program.replace('\'', "'\\''"))
    }
}

/// Where this app is, for another to start it; `None` where it won't be
/// there tomorrow: still on its disk image, or never moved from Downloads,
/// when macOS runs it from a place of its own.
fn program() -> Option<String> {
    let program = std::env::current_exe().ok()?;
    let program = program.to_str()?;
    let passing = program.contains("/AppTranslocation/") || program.starts_with("/Volumes/Seq");
    (!passing).then(|| program.to_owned())
}

/// What a level means, on one line: a row never grows as it is changed.
const fn means(shared: Sharing) -> &'static str {
    match shared {
        Sharing::Nothing => "They can’t see that it exists",
        Sharing::Tables => "Names, columns and Meaning. Their SQL opens in Query, for you to run",
        Sharing::Rows => {
            "They run reads, up to 500 rows each. Columns marked personal are held back"
        }
    }
}

pub(super) const fn level_name(shared: Sharing) -> &'static str {
    match shared {
        Sharing::Nothing => "Nothing",
        Sharing::Tables => "Tables",
        Sharing::Rows => "Rows",
    }
}

/// "Claude Code is connected", "Claude Code and Cursor are connected".
fn connected(apps: &[&str]) -> Option<String> {
    match apps {
        [] => None,
        [one] => Some(format!("{one} is connected")),
        [all @ .., last] => Some(format!("{} and {last} are connected", all.join(", "))),
    }
}

/// General's row for it.
pub(super) fn outside_row(saved: &Saved, palette: &Palette, cx: &Context<Settings>) -> AnyElement {
    let on = ai_switch::read(cx).is_some_and(|switches| switches.outside);
    let apps = cx
        .try_global::<Outside>()
        .and_then(|outside| connected(&outside.apps()));
    let shared = saved
        .connections
        .iter()
        .filter(|conn| conn.ai.shared != Sharing::Nothing)
        .count();
    let said = match (on, apps, shared) {
        (false, ..) => "Off. Lets Claude Code, Codex or Cursor ask your databases".to_owned(),
        (true, Some(apps), _) => apps,
        (true, None, 0) => "On. No database is shared yet".to_owned(),
        (true, None, 1) => "On. One database is shared".to_owned(),
        (true, None, many) => format!("On. {many} databases are shared"),
    };
    let open = Button::new("outside-open", if on { "Change" } else { "Set up" })
        .kind(Kind::Quiet)
        .render(palette)
        .debug_selector(|| "outside-open".to_owned())
        .on_click(cx.listener(|settings, _, window, cx| {
            settings.show(Page::Outside, window, cx);
        }));
    said_row(Icon::Code, "Other AI apps", said, open, palette).into_any_element()
}

impl Settings {
    /// Reads what other apps asked, for the pages that say it: only the
    /// newest, or the list.
    pub(super) fn read_asked(&self, cx: &Context<Self>) {
        let limit = match self.page {
            Page::Outside => 1,
            Page::Asked => LISTED,
            _ => return,
        };
        let asking = cx.global::<Local>().ask(move |store| {
            // This Mac's clock, for the days and times listed.
            let offset = store.local_offset().unwrap_or(0);
            store.asked_outside(limit).map(|asked| (asked, offset))
        });
        cx.spawn(async move |settings, cx| {
            if let Some(Ok(asked)) = asking.await {
                settings
                    .update(cx, |settings, cx| {
                        settings.asked = Some(asked);
                        cx.notify();
                    })
                    // The window closed meanwhile.
                    .ok();
            }
        })
        .detach();
    }

    /// Whether they may ask, how one is set up, and what each connection
    /// shares.
    pub(super) fn outside_page(&self, saved: &Saved, palette: &Palette, cx: &Context<Self>) -> Div {
        let raised = self.raise.as_ref().and_then(|raise| match &raise.change {
            change @ Change::Sharing(_) => Some((self.conn(raise.id)?, change)),
            _ => None,
        });
        if let Some((conn, change)) = raised {
            return self.raise_card(conn, change, palette, cx);
        }
        let on = ai_switch::read(cx).is_some_and(|switches| switches.outside);
        let switch = segmented(palette, "outside", ON_OFF, on, cx, |_, on, _, cx| {
            ai_switch::turn_outside(on, cx);
        });
        let trouble = ai_switch::trouble(cx);
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(Self::back(palette, Page::General, cx))
            .child(title(
                palette,
                "Other AI apps",
                "They ask through Sequelizer, on the plan you already have with them. They never \
                 get a password.",
            ))
            .child(
                sheet(palette)
                    .child(head(
                        "Let other AI apps ask",
                        "While Sequelizer is open. Off ends it at once, for all of them.",
                        switch,
                        palette,
                    ))
                    .children(trouble.map(|why| {
                        row(palette).child(div().text_color(rgb(palette.danger)).child(why))
                    }))
                    .when(on, |d| d.child(self.adding(palette, cx))),
            )
            .when(on, |d| {
                d.child(self.shares(saved, palette, cx))
                    .child(div().px(px(S4)).child(note(
                        palette,
                        "Rows they read go to that app’s AI provider. They never change anything: \
                         an UPDATE or a CREATE opens in Query, for you to read and run.",
                    )))
            })
    }

    /// What to give the app picked, and whether one has connected.
    fn adding(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let pick = segmented(
            palette,
            "outside-app",
            App::ALL,
            self.adding,
            cx,
            |settings, app, _, cx| {
                settings.adding = app;
                settings.copied = false;
                cx.notify();
            },
        );
        let given = program().map(|program| self.adding.given(&program));
        div()
            .border_t_1()
            .border_color(rgb(palette.line))
            .px(px(S4))
            .py(px(S3))
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(S3))
                    .child(div().medium().child("Add Sequelizer to"))
                    .child(pick),
            )
            .child(match given {
                Some(given) => self.given(given, palette, cx),
                None => div().text_color(rgb(palette.danger)).child(
                    "Move Sequelizer to Applications and open it from there first: other apps \
                     need it to stay where it is.",
                ),
            })
            .child(self.heard_from(palette, cx))
    }

    /// The command, or the lines of a settings file, with Copy.
    fn given(&self, given: String, palette: &Palette, cx: &Context<Self>) -> Div {
        let shown = SharedString::from(given);
        let copied = shown.clone(); // a cheap shared string
        div()
            .flex()
            .items_center()
            .gap(px(S2))
            .pl(px(S3))
            .pr(px(S2))
            .py(px(S2))
            .rounded(px(RADIUS))
            .bg(rgb(palette.hover_side))
            .child(div().flex_1().min_w_0().mono().small().child(shown))
            .child(
                Button::new("outside-copy", if self.copied { "Copied" } else { "Copy" })
                    .icon(Icon::Copy)
                    .render(palette)
                    .debug_selector(|| "outside-copy".to_owned())
                    .on_click(cx.listener(move |settings, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copied.to_string()));
                        settings.copied = true;
                        cx.notify();
                    })),
            )
    }

    /// Who is connected and when one last asked; else what to do with the
    /// words over it.
    fn heard_from(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let outside = cx.try_global::<Outside>();
        if let Some(why) = outside.and_then(Outside::trouble) {
            return div()
                .small()
                .text_color(rgb(palette.danger))
                .child(SharedString::from(format!(
                    "Other apps can’t reach Sequelizer: {why}."
                )));
        }
        let last = self.asked.as_ref().and_then(|(asked, _)| asked.first());
        let asked = last.map(|last| {
            let at = u64::try_from(last.at).unwrap_or(0);
            let at = SystemTime::UNIX_EPOCH + Duration::from_secs(at);
            (&*last.app, format!("last asked {}.", ago(at)))
        });
        let apps = outside.map_or_else(Vec::new, Outside::apps);
        let asked = asked.map(|(app, asked)| {
            let who = if apps == [app] { "It" } else { app };
            format!("{who} {asked}")
        });
        let here = connected(&apps);
        let (on, said) = match (here, asked) {
            (Some(here), Some(asked)) => (true, format!("{here}. {asked}")),
            (Some(here), None) => (true, format!("{here}. Nothing was asked yet.")),
            (None, asked) => (
                false,
                format!(
                    "{} {}",
                    self.adding.where_it_goes(),
                    asked.as_deref().unwrap_or("Nothing has connected yet.")
                ),
            ),
        };
        div()
            .flex()
            .items_center()
            .gap(px(TIGHT))
            .small()
            .text_color(rgb(palette.muted))
            .when(on, |d| d.child(dot(palette.ok, 7.)))
            .child(SharedString::from(said))
    }

    /// What each saved connection shares.
    fn shares(&self, saved: &Saved, palette: &Palette, cx: &Context<Self>) -> Div {
        let any = self
            .asked
            .as_ref()
            .is_some_and(|(asked, _)| !asked.is_empty());
        let asked = any.then(|| {
            Button::new("outside-asked", "What they asked")
                .kind(Kind::Quiet)
                .render(palette)
                .debug_selector(|| "outside-asked".to_owned())
                .on_click(cx.listener(|settings, _, window, cx| {
                    settings.show(Page::Asked, window, cx);
                }))
        });
        let says = if saved.connections.is_empty() {
            "No connection is saved yet."
        } else {
            "Every database starts at Nothing."
        };
        sheet(palette)
            .child(head(
                "What they may see",
                says,
                div().children(asked),
                palette,
            ))
            .children(
                saved
                    .connections
                    .iter()
                    .map(|conn| share_row(conn, palette, cx)),
            )
    }

    /// Every statement another app wrote, newest first.
    pub(super) fn asked_page(&self, saved: &Saved, palette: &Palette, cx: &Context<Self>) -> Div {
        let page = div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(Self::back(palette, Page::Outside, cx))
            .child(title(
                palette,
                "What they asked",
                "Every query another AI app wrote, kept on this Mac.",
            ));
        let Some((asked, offset)) = &self.asked else {
            return page;
        };
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let now = now.map_or(0, |now| i64::try_from(now.as_secs()).unwrap_or(0));
        let today = (now + offset).div_euclid(86_400);
        let days = asked.chunk_by(|a, b| day(a, *offset) == day(b, *offset));
        page.children(days.map(|all| {
            let day = all.first().map_or(today, |one| day(one, *offset));
            let count = match all.len() {
                1 => "1 query".to_owned(),
                many => format!("{many} queries"),
            };
            sheet(palette)
                .child(
                    div()
                        .px(px(S4))
                        .py(px(S2))
                        .flex()
                        .justify_between()
                        .child(div().semibold().child(units::day_heading(day, today)))
                        .child(div().small().text_color(rgb(palette.muted)).child(count)),
                )
                .children(all.iter().map(|one| {
                    let conn = saved
                        .connections
                        .iter()
                        .find(|c| c.saved.name == one.connection);
                    asked_row(one, conn.map(|conn| &conn.saved), *offset, palette, cx)
                }))
        }))
        .when(
            asked.len() == usize::try_from(LISTED).unwrap_or(usize::MAX),
            |d| {
                d.child(
                    div()
                        .px(px(S4))
                        .child(note(palette, "The newest 200 are listed.")),
                )
            },
        )
    }
}

/// The day it was asked on, on this Mac's clock.
const fn day(one: &AskedOutside, offset: i64) -> i64 {
    (one.at + offset).div_euclid(86_400)
}

/// A card's first row: its name over what it is for, and its control.
fn head(
    name: &'static str,
    says: &'static str,
    control: impl IntoElement,
    palette: &Palette,
) -> Div {
    div()
        .px(px(S4))
        .py(px(S3))
        .flex()
        .items_center()
        .gap(px(S3))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(div().semibold().child(name))
                .child(note(palette, says)),
        )
        .child(control)
}

/// One saved connection, and how much of it they see.
fn share_row(conn: &Conn, palette: &Palette, cx: &Context<Settings>) -> Div {
    let id = conn.saved.id;
    let on = ai_switch::on(Some(id), cx);
    let name = match &conn.saved.apart {
        Some(apart) => format!("{} ({apart})", conn.saved.group.name),
        None => conn.saved.group.name.to_string(),
    };
    let says = if on {
        means(conn.ai.shared)
    } else {
        "AI is off for it, so nothing is shared"
    };
    row(palette)
        .py(px(S2))
        .child(engine_mark(conn.saved.engine, 20., palette))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(S2))
                        .child(div().medium().truncate().child(SharedString::from(name)))
                        .child(environment_cell(palette, &conn.saved.environment)),
                )
                .child(
                    div()
                        .small()
                        .truncate()
                        .text_color(rgb(palette.muted))
                        .child(says),
                ),
        )
        .when(on, |d| {
            d.child(segmented(
                palette,
                SharedString::from(format!("share-{id}")),
                Sharing::ALL.map(|level| (level, level_name(level), None)),
                conn.ai.shared,
                cx,
                move |settings, level, window, cx| {
                    settings.ask_change(id, Change::Sharing(level), window, cx);
                },
            ))
        })
}

/// One statement: when, its first words, who asked and what came of it.
fn asked_row(
    one: &AskedOutside,
    saved: Option<&SavedConnection>,
    offset: i64,
    palette: &Palette,
    cx: &Context<Settings>,
) -> Div {
    let minutes = (one.at + offset).rem_euclid(86_400) / 60;
    let place = saved.map_or_else(
        || "a connection since removed".to_owned(),
        // Dots part the line's own words.
        |saved| format!("{}, {}", saved.group.name, saved.place()),
    );
    // One line, and no more of it than could be drawn.
    let sql: String = one
        .sql
        .chars()
        .take(300)
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect();
    let id = one.id;
    let open = saved.map(|saved| {
        let connection = saved.id;
        // The button's own copy, for its tab.
        let sql = one.sql.clone();
        Button::new(SharedString::from(format!("asked-{id}")), "Open in Query")
            .kind(Kind::Quiet)
            .small()
            .render(palette)
            .debug_selector(move || format!("asked-{id}"))
            .on_click(cx.listener(move |_, event, _, cx| {
                // Each press opens another tab of it.
                let (sql, place) = (sql.clone(), Place::pressed(event));
                cx.defer(move |cx| {
                    windows::open_saved(connection, Then::Write { sql, from: None }, place, cx);
                });
            }))
    });
    row(palette)
        .py(px(S2))
        .child(
            div()
                .w(px(42.))
                .flex_none()
                .small()
                .tabular()
                .text_color(rgb(palette.muted))
                .child(format!("{:02}:{:02}", minutes / 60, minutes % 60)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .mono()
                        .small()
                        .truncate()
                        .child(SharedString::from(sql)),
                )
                .child(
                    div()
                        .small()
                        .truncate()
                        .text_color(rgb(palette.muted))
                        .child(SharedString::from(format!(
                            "{} · {place} · {}",
                            one.app, one.outcome
                        ))),
                ),
        )
        .children(open)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_an_app_is_given_survives_a_folder_with_spaces() {
        let usual = "/Applications/Sequelizer.app/Contents/MacOS/sequelizer";
        assert_eq!(
            App::ClaudeCode.given(usual),
            format!("claude mcp add --scope user sequelizer -- {usual} mcp")
        );
        let odd = "/Users/a b/it's \"here\"/sequelizer";
        assert_eq!(
            App::Codex.given(odd),
            r#"codex mcp add sequelizer -- '/Users/a b/it'\''s "here"/sequelizer' mcp"#
        );
        let file = sequelizer_engine::json::read(&App::Cursor.given(odd)).unwrap();
        let server = file.get("mcpServers").unwrap().get("sequelizer").unwrap();
        assert_eq!(server.get("command").unwrap().text(), Some(odd));
    }

    #[test]
    fn who_is_connected_is_one_sentence() {
        assert_eq!(connected(&[]), None);
        assert_eq!(connected(&["Cursor"]).unwrap(), "Cursor is connected");
        assert_eq!(
            connected(&["Claude Code", "Codex", "Cursor"]).unwrap(),
            "Claude Code, Codex and Cursor are connected"
        );
    }
}
