//! Settings › Shortcuts: what each key does.
//!
//! The list names actions, never keys: each action's keys are read from
//! the keymap the app runs with, so this can't drift from the bindings.

use gpui::{
    Action, App, Context, IntoElement, Keystroke, ParentElement as _, Render, Styled, Subscription,
    Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::Capabilities;

use crate::charts::events::MarkEvent;
use crate::settings::{row, sheet, title};
use crate::theme::size::{S2, S3};
use crate::theme::{self, Palette};
use crate::{editor, grid, shell};

/// One section: its heading and what is in it.
type Section = (&'static str, Vec<(&'static str, Box<dyn Action>)>);

/// Everything worth a key, by where it works.
fn sections() -> [Section; 7] {
    [
        (
            "Connections and windows",
            vec![
                ("New connection", Box::new(crate::NewConnection)),
                ("All connections", Box::new(crate::ShowConnections)),
                ("New window", Box::new(crate::NewWindow)),
                ("Settings", Box::new(crate::ShowSettings)),
                ("Close window", Box::new(crate::CloseWindow)),
                ("Minimise", Box::new(crate::Minimize)),
            ],
        ),
        (
            "Tabs and panels",
            vec![
                ("New query tab", Box::new(shell::NewTab)),
                ("New conversation", Box::new(shell::NewConversation)),
                ("Back where you came from", Box::new(shell::GoBack)),
                ("Forward again", Box::new(shell::GoForward)),
                ("Close tab", Box::new(shell::CloseTab)),
                ("Reopen the tab closed last", Box::new(shell::ReopenTab)),
                ("Next tab", Box::new(shell::NextTab)),
                ("Previous tab", Box::new(shell::PreviousTab)),
                (
                    "Go to anything: a table, a column, another connection",
                    Box::new(shell::GoToObject),
                ),
                ("Commands…", Box::new(shell::Commands)),
                ("Show or hide the list", Box::new(shell::ToggleList)),
            ],
        ),
        (
            "Converse",
            vec![
                ("The question before", Box::new(shell::EarlierQuestion)),
                ("The question after", Box::new(shell::LaterQuestion)),
                ("Ask on the side", Box::new(shell::AskOnTheSide)),
                (
                    "Find in the conversation",
                    Box::new(shell::FindInConversation),
                ),
            ],
        ),
        ("Editor", editing()),
        (
            "Results",
            vec![
                ("Peek at a value", Box::new(grid::Peek)),
                ("Read a value beside the rows", Box::new(grid::Beside)),
                ("Find in a value", Box::new(grid::Find)),
                ("Copy as text", Box::new(grid::Copy)),
                ("Copy with column names", Box::new(grid::CopyWithNames)),
                ("Select whole rows", Box::new(grid::SelectRows)),
                ("Select everything", Box::new(grid::SelectAll)),
                ("First row", Box::new(grid::First)),
                ("Last row", Box::new(grid::Last)),
            ],
        ),
        (
            "Explorer",
            vec![
                (
                    "Previous object",
                    Box::new(shell::explorer_actions::SelectPrevious),
                ),
                ("Next object", Box::new(shell::explorer_actions::SelectNext)),
                ("Open it", Box::new(shell::explorer_actions::OpenSelected)),
                (
                    "Peek at it",
                    Box::new(shell::explorer_actions::PeekSelected),
                ),
                (
                    "Close the peek or menu",
                    Box::new(shell::explorer_actions::Dismiss),
                ),
            ],
        ),
        (
            "Fields",
            vec![
                ("Next field", Box::new(crate::field::Next)),
                ("Previous field", Box::new(crate::field::Previous)),
            ],
        ),
    ]
}

fn editing() -> Vec<(&'static str, Box<dyn Action>)> {
    vec![
        ("Run the statement", Box::new(editor::RunStatement)),
        ("Run them all", Box::new(editor::RunAll)),
        ("Explain the statement", Box::new(editor::Explain)),
        ("Explain with actual times", Box::new(editor::ExplainRun)),
        (
            "Edit the statement with the AI",
            Box::new(shell::EditWithAi),
        ),
        ("Save the tab", Box::new(shell::SaveSql)),
        ("Save it under a new name", Box::new(shell::SaveSqlAs)),
        ("Open a .sql file", Box::new(shell::OpenFile)),
        ("Stop it", Box::new(crate::Cancel)),
        ("Completions", Box::new(editor::ShowCompletions)),
        ("Comment or uncomment", Box::new(editor::ToggleComment)),
        ("Select the next match", Box::new(editor::SelectNext)),
        ("Add a cursor above", Box::new(editor::AddCursorAbove)),
        ("Add a cursor below", Box::new(editor::AddCursorBelow)),
        ("Select the line", Box::new(editor::SelectLine)),
        ("Move the line up", Box::new(editor::MoveLineUp)),
        ("Move the line down", Box::new(editor::MoveLineDown)),
        ("Duplicate the line", Box::new(editor::DuplicateLine)),
        ("Delete the line", Box::new(editor::DeleteLine)),
    ]
}

/// Whether `action` is the AI's: not offered while it is off.
pub fn is_ai(action: &dyn Action) -> bool {
    let action = action.as_any();
    action.is::<shell::EditWithAi>()
        || action.is::<shell::ShowConverse>()
        || action.is::<shell::NewConversation>()
        || action.is::<shell::CopyConversation>()
        || action.is::<shell::EarlierQuestion>()
        || action.is::<shell::LaterQuestion>()
        || action.is::<shell::AskOnTheSide>()
        || action.is::<shell::FindInConversation>()
}

/// Whether `action` works on the tab in front though the whole window
/// listens for it: picked over a full page, the tab is shown first.
pub fn is_a_tabs(action: &dyn Action) -> bool {
    let action = action.as_any();
    action.is::<shell::EditWithAi>()
        || action.is::<shell::SaveSql>()
        || action.is::<shell::SaveSqlAs>()
        || action.is::<shell::SaveToFile>()
        || action.is::<shell::CompareTable>()
}

/// What ⌘K offers to do, by name: what makes sense from anywhere in a
/// work window, most used first. Each acts on the page the palette was
/// opened over, or on the tab in front where it is a tab's.
pub fn commands(can: Capabilities) -> Vec<(&'static str, Box<dyn Action>)> {
    let mut all: Vec<(&'static str, Box<dyn Action>)> = vec![
        ("Run the statement", Box::new(editor::RunStatement)),
        ("Run them all", Box::new(editor::RunAll)),
        ("Stop it", Box::new(crate::Cancel)),
        ("Explain the statement", Box::new(editor::Explain)),
        ("Explain with actual times", Box::new(editor::ExplainRun)),
        (
            "Edit the statement with the AI",
            Box::new(shell::EditWithAi),
        ),
        ("Save the tab", Box::new(shell::SaveSql)),
        ("Save it under a new name", Box::new(shell::SaveSqlAs)),
        ("Save it to a file", Box::new(shell::SaveToFile)),
        ("Open a .sql file", Box::new(shell::OpenFile)),
        ("Show saved SQL", Box::new(shell::ShowSaved)),
        ("The database's own page", Box::new(shell::ShowDatabase)),
        ("What changed in the database", Box::new(shell::ShowChanged)),
        ("Diagram of the schema", Box::new(shell::ShowDiagram)),
        (
            "Mark an event on the charts",
            Box::new(MarkEvent::On(crate::units::today())),
        ),
        ("New query tab", Box::new(shell::NewTab)),
        ("New conversation", Box::new(shell::NewConversation)),
        (
            "Copy the conversation for debugging",
            Box::new(shell::CopyConversation),
        ),
        ("Back where you came from", Box::new(shell::GoBack)),
        ("Go to a table, view, column…", Box::new(shell::GoToObject)),
        ("Comment or uncomment", Box::new(editor::ToggleComment)),
        ("Show or hide the list", Box::new(shell::ToggleList)),
        ("Switch light or dark", Box::new(shell::ToggleAppearance)),
        ("Next tab", Box::new(shell::NextTab)),
        ("Previous tab", Box::new(shell::PreviousTab)),
        ("Close tab", Box::new(shell::CloseTab)),
        ("Reopen the tab closed last", Box::new(shell::ReopenTab)),
        ("Show history", Box::new(shell::ShowHistory)),
        (
            "Explorer: the database's tables and everything in it",
            Box::new(shell::ShowExplorer),
        ),
        ("Query: write and run SQL", Box::new(shell::ShowQuery)),
        (
            "Converse: ask about this database",
            Box::new(shell::ShowConverse),
        ),
        (
            "Dashboards: questions side by side",
            Box::new(shell::ShowDashboards),
        ),
        (
            "Questions: queries worth keeping",
            Box::new(shell::ShowQuestions),
        ),
        (
            "Same SQL in the next environment's window",
            Box::new(shell::NextEnvironment),
        ),
        (
            "Same SQL in the previous environment's window",
            Box::new(shell::PreviousEnvironment),
        ),
        (
            "Compare with…: this table or query on another environment",
            Box::new(shell::CompareTable),
        ),
        ("Reconnect", Box::new(shell::Reconnect)),
        ("Edit connection", Box::new(shell::EditConnection)),
        ("Close window", Box::new(crate::CloseWindow)),
        (
            "Other windows: cycle through them",
            Box::new(crate::CycleWindows),
        ),
        ("New connection", Box::new(crate::NewConnection)),
        ("All connections", Box::new(crate::ShowConnections)),
        ("New window", Box::new(crate::NewWindow)),
        ("Settings", Box::new(crate::ShowSettings)),
        ("Keyboard shortcuts", Box::new(crate::ShowShortcuts)),
        ("Licences", Box::new(crate::ShowLicences)),
    ];
    // Each server's own sections, as the rail has them.
    if can.snapshots {
        all.push((
            "Lake: every change to it, and its upkeep",
            Box::new(shell::ShowOptimise),
        ));
    } else if can.statement_stats {
        all.push((
            "Optimise: what is slow, and what to do about it",
            Box::new(shell::ShowOptimise),
        ));
    }
    if can.has_monitor() {
        all.push((
            "Monitor: what the server is doing now",
            Box::new(shell::ShowMonitor),
        ));
    }
    all
}

/// `action`'s keys as the Mac writes them, read from the keymap the app
/// runs with, each once.
pub fn chords(action: &dyn Action, cx: &App) -> Vec<String> {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    keymap
        .bindings_for_action(action)
        .filter_map(|binding| {
            // Only single chords; none of ours is a sequence.
            match binding.keystrokes() {
                [one] => Some(chord(one.inner())),
                _ => None,
            }
        })
        .fold(Vec::new(), |mut chords: Vec<String>, chord| {
            if !chords.contains(&chord) {
                chords.push(chord);
            }
            chords
        })
}

/// A key chord as the Mac writes it: ⌃⌥⇧⌘ then the key, "⌘⇧]".
pub fn chord(keystroke: &Keystroke) -> String {
    let m = keystroke.modifiers;
    let key = match keystroke.key.as_str() {
        "enter" => "↵",
        "escape" => "Esc",
        "space" => "Space",
        "tab" => "⇥",
        "backspace" => "⌫",
        "delete" => "⌦",
        "up" => "↑",
        "down" => "↓",
        "left" => "←",
        "right" => "→",
        "pageup" => "Page Up",
        "pagedown" => "Page Down",
        "home" => "Home",
        "end" => "End",
        other => other,
    };
    // A letter is written as on the keycap.
    let key = if key.chars().count() == 1 {
        key.to_uppercase()
    } else {
        key.to_owned()
    };
    [
        (m.control, "⌃"),
        (m.alt, "⌥"),
        (m.shift, "⇧"),
        (m.platform, "⌘"),
    ]
    .into_iter()
    .filter_map(|(held, symbol)| held.then_some(symbol))
    .chain(std::iter::once(key.as_str()))
    .collect()
}

/// The ones worth learning first, as the page opens with them.
fn first() -> Vec<(&'static str, Box<dyn Action>)> {
    vec![
        ("Go to anything", Box::new(shell::GoToObject)),
        ("Back where you came from", Box::new(shell::GoBack)),
        ("Run the statement", Box::new(editor::RunStatement)),
        ("New query tab", Box::new(shell::NewTab)),
        ("New conversation", Box::new(shell::NewConversation)),
        (
            "Same query on the next environment",
            Box::new(shell::NextEnvironment),
        ),
        ("All connections", Box::new(crate::ShowConnections)),
    ]
}

/// One shortcut: what it does, and its chords as the Mac writes them.
type Row = (&'static str, Vec<String>);
/// A section's heading and its shortcuts.
type Group = (&'static str, Vec<Row>);

/// Settings › Shortcuts: the few to learn first, then all the others by
/// where they work.
pub struct Shortcuts {
    /// Read from the keymap as the page opens, and again as AI is turned
    /// on or off; the first has no heading.
    groups: Vec<Group>,
    _switched: Subscription,
}

impl Shortcuts {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let switched = cx.observe_global::<crate::ai_switch::Switches>(|page, cx| {
            page.groups = Self::read(cx);
            cx.notify();
        });
        Self {
            groups: Self::read(cx),
            _switched: switched,
        }
    }

    fn read(cx: &App) -> Vec<Group> {
        let ai = crate::ai_switch::in_app(cx);
        let learn = first();
        let told = |action: &dyn Action| learn.iter().any(|(_, one)| one.partial_eq(action));
        let others = sections().into_iter().map(|(heading, actions)| {
            let rest = actions.into_iter().filter(|(_, one)| !told(one.as_ref()));
            (heading, rest.collect::<Vec<_>>())
        });
        let others: Vec<_> = others.collect();
        // Seven keys in one line, from the first section's to the last's.
        let first = chords(&shell::ShowExplorer, cx).into_iter().next();
        let last = chords(&shell::ShowMonitor, cx).into_iter().next();
        let rail = first.zip(last).map(|(first, last)| {
            let keys = vec![format!("{first} to {last}")];
            ("Explorer, Query and the other sections", keys)
        });
        let mut groups: Vec<Group> = std::iter::once(("", learn))
            .chain(others)
            .map(|(heading, actions)| {
                let rows = actions
                    .into_iter()
                    .filter(|(_, action)| ai || !is_ai(action.as_ref()))
                    .map(|(label, action)| (label, chords(action.as_ref(), cx)))
                    .filter(|(_, chords)| !chords.is_empty())
                    .collect();
                (heading, rows)
            })
            .filter(|(_, rows): &Group| !rows.is_empty())
            .collect();
        if let Some((_, learn)) = groups.first_mut() {
            // After going, going back and running.
            let at = 3.min(learn.len());
            learn.splice(at..at, rail);
        }
        groups
    }
}

impl Render for Shortcuts {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette: &Palette = theme::palette(cx);
        let line = |(label, chords): &Row| {
            row(palette)
                .child(div().flex_1().min_w_0().truncate().child(*label))
                .child(
                    div()
                        .text_color(rgb(palette.muted))
                        .child(chords.join("  or  ")),
                )
        };
        let group = |(heading, rows): &Group| {
            div()
                .flex()
                .flex_col()
                .gap(px(S2))
                .when(!heading.is_empty(), |d| {
                    d.child(
                        div()
                            .pt(px(S3))
                            .text_color(rgb(palette.muted))
                            .child(*heading),
                    )
                })
                .child(sheet(palette).children(rows.iter().map(line)))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(title(
                palette,
                "Shortcuts",
                "The ones worth learning first.",
            ))
            .children(self.groups.iter().map(group))
    }
}

#[cfg(test)]
mod tests {
    use gpui::Keystroke;

    use super::{Shortcuts, chord, commands, sections};
    use sequelizer_engine::Engine;

    fn written(source: &'static str) -> String {
        chord(&Keystroke::parse(source).unwrap())
    }

    #[test]
    fn chords_are_written_as_on_the_mac() {
        assert_eq!(written("cmd-enter"), "⌘↵");
        assert_eq!(written("cmd-shift-]"), "⇧⌘]");
        assert_eq!(written("ctrl-shift-tab"), "⌃⇧⇥");
        assert_eq!(written("cmd-alt-up"), "⌥⌘↑");
        assert_eq!(written("cmd-d"), "⌘D");
        assert_eq!(written("space"), "Space");
        assert_eq!(written("ctrl-space"), "⌃Space");
    }

    /// The page may open before the switch is read: the AI's keys come and
    /// go with it.
    #[gpui::test]
    fn the_ais_keys_follow_its_switch(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext as _;

        use crate::ai_switch::{self, in_app};

        cx.executor().allow_parking();
        cx.update(|cx| {
            crate::shell::bind_keys(cx);
            cx.set_global(crate::local::Local::start(None).unwrap());
            ai_switch::start(cx);
        });
        let page = cx.new(Shortcuts::new);
        let listed = |cx: &gpui::TestAppContext| {
            page.read_with(cx, |page, _| {
                let mut rows = page.groups.iter().flat_map(|(_, rows)| rows);
                rows.any(|(label, _)| *label == "New conversation")
            })
        };
        assert!(!cx.read(in_app) && !listed(cx));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !cx.read(in_app) {
            assert!(std::time::Instant::now() < deadline, "the switch read");
            std::thread::sleep(std::time::Duration::from_millis(5));
            cx.run_until_parked();
        }
        assert!(listed(cx));
        cx.update(|cx| ai_switch::turn_app(false, cx));
        cx.run_until_parked();
        assert!(!listed(cx));
    }

    #[test]
    fn nothing_is_listed_twice() {
        let mut seen = std::collections::BTreeSet::new();
        for (_, entries) in sections() {
            for (label, action) in entries {
                assert!(seen.insert((label, action.name())), "{label} twice");
            }
        }
        for engine in Engine::ALL {
            let can = engine.capabilities(engine.oldest_supported());
            let mut seen = std::collections::BTreeSet::new();
            for (label, _) in commands(can) {
                assert!(seen.insert(label), "{label} twice in ⌘K");
            }
            let has = |section: &str| seen.iter().any(|label| label.starts_with(section));
            assert_eq!(has("Lake:"), can.snapshots);
            assert_eq!(has("Monitor:"), can.has_monitor());
            // A database in a file has neither.
            assert_eq!(has("Optimise:"), can.statement_stats && !can.snapshots);
        }
    }
}
