//! Help › Keyboard Shortcuts: what each key does, in one window.
//!
//! The list names actions, never keys: each action's keys are read from
//! the keymap the app runs with, so this can't drift from the bindings.

use gpui::{
    Action, App, Context, IntoElement, Keystroke, ParentElement as _, Render, Styled, Window, div,
    px, rgb,
};

use crate::theme::size::{S2, S3, S4, S6};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::keys_chip;
use crate::{editor, grid, shell};

/// One section: its heading and what is in it.
type Section = (&'static str, Vec<(&'static str, Box<dyn Action>)>);

/// Everything worth a key, by where it works.
fn sections() -> [Section; 6] {
    [
        (
            "Connections and windows",
            vec![
                ("New connection", Box::new(crate::NewConnection)),
                ("Home, or a new window", Box::new(crate::ShowConnections)),
                ("Close window", Box::new(crate::CloseWindow)),
                ("Minimise", Box::new(crate::Minimize)),
            ],
        ),
        (
            "Tabs and panels",
            vec![
                ("New query tab", Box::new(shell::NewTab)),
                ("Close tab", Box::new(shell::CloseTab)),
                ("Next tab", Box::new(shell::NextTab)),
                ("Previous tab", Box::new(shell::PreviousTab)),
                (
                    "Go to anything: a table, a column, another connection",
                    Box::new(shell::GoToObject),
                ),
                ("Commands…", Box::new(shell::Commands)),
                ("Show or hide the list", Box::new(shell::ToggleList)),
                (
                    "Show or hide the assistant",
                    Box::new(shell::ToggleAssistant),
                ),
                ("Admin: sessions and locks", Box::new(shell::ShowAdmin)),
            ],
        ),
        (
            "Editor",
            vec![
                ("Run the statement", Box::new(editor::RunStatement)),
                ("Run them all", Box::new(editor::RunAll)),
                ("Explain the statement", Box::new(editor::Explain)),
                ("Explain with actual times", Box::new(editor::ExplainRun)),
                (
                    "Edit the statement with the AI",
                    Box::new(shell::EditWithAi),
                ),
                ("Save the SQL", Box::new(shell::SaveSql)),
                ("Save it under a new name", Box::new(shell::SaveSqlAs)),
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
            ],
        ),
        (
            "Results",
            vec![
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

/// Whether `action` is the AI's: not offered while it is off.
pub fn is_ai(action: &dyn Action) -> bool {
    let action = action.as_any();
    action.is::<shell::ToggleAssistant>()
        || action.is::<shell::EditWithAi>()
        || action.is::<shell::ShowConverse>()
}

/// What ⌘K offers to do, by name: what makes sense from anywhere in a
/// work window, most used first. Each acts where focus goes once the
/// palette closes, the active tab's editor.
pub fn commands() -> Vec<(&'static str, Box<dyn Action>)> {
    vec![
        ("Run the statement", Box::new(editor::RunStatement)),
        ("Run them all", Box::new(editor::RunAll)),
        ("Stop it", Box::new(crate::Cancel)),
        ("Explain the statement", Box::new(editor::Explain)),
        ("Explain with actual times", Box::new(editor::ExplainRun)),
        (
            "Edit the statement with the AI",
            Box::new(shell::EditWithAi),
        ),
        ("Save the SQL", Box::new(shell::SaveSql)),
        ("Save it under a new name", Box::new(shell::SaveSqlAs)),
        ("Show saved SQL", Box::new(shell::ShowSaved)),
        ("Database overview", Box::new(shell::ShowOverview)),
        ("What changed in the database", Box::new(shell::ShowChanged)),
        (
            "Atlas: what is known about this database",
            Box::new(shell::ShowAtlas),
        ),
        ("Admin: sessions and locks", Box::new(shell::ShowAdmin)),
        ("New query tab", Box::new(shell::NewTab)),
        ("Go to a table, view, column…", Box::new(shell::GoToObject)),
        ("Comment or uncomment", Box::new(editor::ToggleComment)),
        ("Show or hide the list", Box::new(shell::ToggleList)),
        (
            "Show or hide the assistant",
            Box::new(shell::ToggleAssistant),
        ),
        ("Switch light or dark", Box::new(shell::ToggleAppearance)),
        ("Next tab", Box::new(shell::NextTab)),
        ("Previous tab", Box::new(shell::PreviousTab)),
        ("Close tab", Box::new(shell::CloseTab)),
        ("Show history", Box::new(shell::ShowHistory)),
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
            "Optimise: what is slow, and what to do about it",
            Box::new(shell::ShowOptimise),
        ),
        (
            "Monitor: what the server is doing now",
            Box::new(shell::ShowMonitor),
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
        ("Home, or a new window", Box::new(crate::ShowConnections)),
        ("Settings", Box::new(crate::ShowSettings)),
        ("Keyboard shortcuts", Box::new(crate::ShowShortcuts)),
        ("Licences", Box::new(crate::ShowLicences)),
    ]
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

/// One shortcut: what it does, and its chords as the Mac writes them.
type Row = (&'static str, Vec<String>);
/// A section's heading and its shortcuts.
type Group = (&'static str, Vec<Row>);

pub struct Shortcuts {
    /// Each section's rows with their chords, read once from the keymap.
    rows: Vec<Group>,
}

impl Shortcuts {
    pub fn new(cx: &App) -> Self {
        let ai = crate::ai_switch::in_app(cx);
        let rows = sections()
            .into_iter()
            .map(|(heading, actions)| {
                let rows = actions
                    .into_iter()
                    .filter(|(_, action)| ai || !is_ai(action.as_ref()))
                    .map(|(label, action)| (label, chords(action.as_ref(), cx)))
                    .filter(|(_, chords)| !chords.is_empty())
                    .collect();
                (heading, rows)
            })
            .collect();
        Self { rows }
    }
}

impl Render for Shortcuts {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette: &Palette = theme::palette(cx);
        let section =
            |(heading, rows): &Group| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .caption()
                            .text_color(rgb(palette.muted))
                            .child(*heading),
                    )
                    .children(rows.iter().map(|(label, chords)| {
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(S3))
                            .child(div().body().child(*label))
                            .child(div().flex().gap(px(S2)).children(
                                chords.iter().map(|c| keys_chip(c.clone(), palette, false)),
                            ))
                    }))
            };
        let (left, right) = self.rows.split_at(self.rows.len().div_ceil(2));
        div()
            .ui()
            .size_full()
            .bg(rgb(palette.work))
            .text_color(rgb(palette.work_text))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .px(px(S6))
                    .pb(px(S4))
                    .flex()
                    .gap(px(S6))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(S4))
                            .children(left.iter().map(section)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(S4))
                            .children(right.iter().map(section)),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui::Keystroke;

    use super::{chord, commands, sections};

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

    #[test]
    fn nothing_is_listed_twice() {
        let mut seen = std::collections::BTreeSet::new();
        for (_, entries) in sections() {
            for (label, action) in entries {
                assert!(seen.insert((label, action.name())), "{label} twice");
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        for (label, _) in commands() {
            assert!(seen.insert(label), "{label} twice in ⌘K");
        }
    }
}
