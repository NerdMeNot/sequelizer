//! A change proposed to one statement, shown where it is: the new text is
//! in the buffer as one edit, its added lines tinted, and the lines it
//! removed drawn between them as rows that aren't text. Room can be made
//! above the statement for what asked for the change. Until the change
//! is kept or undone, the text can't be typed in.

use std::ops::Range;

use gpui::{AnyView, Context, SharedString};
use sequelizer_editor::diff::{self, Change};

use super::SqlEditor;

/// A row drawn that isn't a line of the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ghost {
    /// Room for a view laid over it.
    Blank,
    /// A line the proposed change takes out.
    Removed(SharedString),
}

/// What a row of the editor is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row<'a> {
    Line(usize),
    Ghost(&'a Ghost),
}

/// The rows that aren't text, each group drawn before buffer line
/// `before` (the line count: after the last line), in order.
#[derive(Debug, Default)]
pub struct Rows {
    groups: Vec<(usize, Vec<Ghost>)>,
}

impl Rows {
    /// The row buffer line `line` is drawn on.
    pub fn row_of(&self, line: usize) -> usize {
        line + self
            .groups
            .iter()
            .filter(|(before, _)| *before <= line)
            .map(|(_, ghosts)| ghosts.len())
            .sum::<usize>()
    }

    /// The first row of the ghosts before `line`, or its own row.
    pub fn first_before(&self, line: usize) -> usize {
        let here: usize = self
            .groups
            .iter()
            .filter(|(before, _)| *before == line)
            .map(|(_, ghosts)| ghosts.len())
            .sum();
        self.row_of(line) - here
    }

    /// Every row that isn't text.
    pub fn ghosts(&self) -> usize {
        self.groups.iter().map(|(_, ghosts)| ghosts.len()).sum()
    }

    /// What row `row` is, for a text of `lines` lines; past the end, none.
    pub fn at(&self, row: usize, lines: usize) -> Option<Row<'_>> {
        let mut passed = 0;
        for (before, ghosts) in &self.groups {
            // Lines before this group, then the group.
            let start = before + passed;
            if row < start {
                break;
            }
            if row < start + ghosts.len() {
                return ghosts.get(row - start).map(Row::Ghost);
            }
            passed += ghosts.len();
        }
        let line = row - passed;
        (line < lines).then_some(Row::Line(line))
    }

    /// The buffer line at or after row `row`, for mapping a point to text.
    pub fn line_near(&self, row: usize, lines: usize) -> usize {
        let last = lines.saturating_sub(1);
        (row..=row + self.ghosts())
            .find_map(|r| match self.at(r, lines) {
                Some(Row::Line(line)) => Some(line),
                _ => None,
            })
            .unwrap_or(last)
            .min(last)
    }
}

/// The change waiting to be kept or undone.
#[derive(Debug)]
pub(super) struct Proposal {
    /// Where the statement starts, and its text before.
    start: usize,
    original: Box<str>,
    /// Where the change ends.
    end: usize,
    /// Buffer lines the change added or rewrote.
    pub(super) added: Vec<usize>,
    /// Lines it took out, each before the buffer line it preceded.
    removed: Vec<(usize, Vec<Ghost>)>,
}

/// The text as it was, and what has changed in it since.
#[derive(Debug)]
pub(super) struct Marks {
    from: Box<str>,
    /// Buffer lines added or rewritten since.
    pub(super) added: Vec<usize>,
    /// How many lines went.
    gone: usize,
}

/// Room laid over blank rows before a line.
pub(super) struct Room {
    pub(super) line: usize,
    pub(super) rows: usize,
    pub(super) view: AnyView,
}

/// The added lines and the removed ones of `original` becoming `after`,
/// with `after` starting on buffer line `first`.
fn marks(original: &str, after: &str, first: usize) -> (Vec<usize>, Vec<(usize, Vec<Ghost>)>) {
    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut taken: Vec<Ghost> = Vec::new();
    let mut line = first;
    for change in diff::lines(original, after) {
        match change {
            Change::Removed(text) => {
                // Drawn text owns its string.
                taken.push(Ghost::Removed(SharedString::from(text.to_owned())));
            }
            Change::Same(_) | Change::Added(_) => {
                if !taken.is_empty() {
                    removed.push((line, std::mem::take(&mut taken)));
                }
                if matches!(change, Change::Added(_)) {
                    added.push(line);
                }
                line += 1;
            }
        }
    }
    if !taken.is_empty() {
        removed.push((line, taken));
    }
    (added, removed)
}

impl SqlEditor {
    /// Whether the text can't be typed in now.
    pub(super) fn locked(&self) -> bool {
        self.read_only || self.proposal.is_some()
    }

    /// Marks, from now on, the lines that differ from the text as it is.
    pub fn mark_from_here(&mut self, cx: &mut Context<Self>) {
        self.marks = Some(Marks {
            from: self.editor.text().into(),
            added: Vec::new(),
            gone: 0,
        });
        cx.notify();
    }

    /// The text changes are marked against.
    pub fn marked_from(&self) -> Option<&str> {
        self.marks.as_ref().map(|marks| &*marks.from)
    }

    /// How many lines were added since then, and how many went.
    pub fn changed_lines(&self) -> (usize, usize) {
        let marks = self.marks.as_ref();
        marks.map_or((0, 0), |marks| (marks.added.len(), marks.gone))
    }

    /// Compares the text again, after an edit.
    pub(super) fn mark_changes(&mut self) {
        if let Some(before) = &mut self.marks {
            let (added, removed) = marks(&before.from, self.editor.text(), 0);
            before.added = added;
            before.gone = removed.iter().map(|(_, lines)| lines.len()).sum();
        }
    }

    /// The buffer lines tinted as new: a proposal's, else those changed.
    pub(super) fn added_lines(&self) -> &[usize] {
        let proposed = self.proposal.as_ref().map(|proposal| &proposal.added);
        let changed = self.marks.as_ref().map(|marks| &marks.added);
        proposed.or(changed).map_or(&[], Vec::as_slice)
    }

    /// Makes `rows` rows of room before the line holding `offset`, and
    /// lays `view` over them.
    pub fn open_room(&mut self, offset: usize, rows: usize, view: AnyView, cx: &mut Context<Self>) {
        let line = self.editor.buffer().line_of(offset);
        self.room = Some(Room { line, rows, view });
        self.regroup();
        // The room shows: its line scrolls into view.
        let offset = self.editor.buffer().line_start(line);
        self.act(cx, |editor| editor.click(offset));
    }

    pub fn close_room(&mut self, cx: &mut Context<Self>) {
        if self.room.take().is_some() {
            self.regroup();
            cx.notify();
        }
    }

    /// Puts `after` in place of `range`, which must hold `expected`, as a
    /// proposal: one edit, shown as a change from what was there. A
    /// proposal already waiting is undone first, and `range` and
    /// `expected` are then its own. `false` if the text had changed.
    pub fn propose(
        &mut self,
        range: Range<usize>,
        expected: &str,
        after: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let (range, original) = match self.proposal.take() {
            Some(waiting) => {
                self.editor.undo();
                self.apply_changes(cx);
                (
                    waiting.start..waiting.start + waiting.original.len(),
                    waiting.original,
                )
            }
            None => (range, expected.into()),
        };
        if self.read_only || self.editor.buffer().slice(range.clone()) != &*original {
            self.regroup();
            cx.notify();
            return false;
        }
        self.act(cx, |editor| {
            editor.set_selections(vec![sequelizer_editor::Selection::new(
                range.start,
                range.end,
            )]);
            editor.type_text(after);
            // Read from its start: its end would scroll that away.
            editor.click(range.start);
        });
        let first = self.editor.buffer().line_of(range.start);
        let (added, removed) = marks(&original, after, first);
        self.proposal = Some(Proposal {
            start: range.start,
            end: range.start + after.len(),
            original,
            added,
            removed,
        });
        self.regroup();
        cx.notify();
        true
    }

    /// Keeps the proposed change: it is the person's edit now, one ⌘Z
    /// away from what was there.
    pub fn keep(&mut self, cx: &mut Context<Self>) {
        if let Some(kept) = self.proposal.take() {
            // Typing goes on after it.
            self.act(cx, |editor| editor.click(kept.end));
            self.regroup();
            cx.emit(super::EditorEvent::Edited);
            cx.notify();
        }
    }

    /// Undoes the proposed change.
    pub fn reject(&mut self, cx: &mut Context<Self>) {
        if self.proposal.take().is_some() {
            self.editor.undo();
            self.apply_changes(cx);
            self.regroup();
            cx.notify();
        }
    }

    /// The rows in view, first and past the last, for a text area of
    /// `height`: a couple more than fit, so a part row shows.
    pub(super) fn visible_rows(
        &self,
        height: gpui::Pixels,
        line_height: gpui::Pixels,
    ) -> (usize, usize) {
        let rows = self.editor.buffer().line_count() + self.rows.ghosts();
        let first = crate::units::index_of(self.scroll.y / line_height, rows.saturating_sub(1));
        let visible = crate::units::index_of(height / line_height, usize::MAX) + 2;
        (first, (first + visible).min(rows))
    }

    /// The line the hint is drawn on: the one cursor's, while that line
    /// is empty and the text is not, and nothing else waits on it.
    pub(super) fn hint_line(&self, focused: bool) -> Option<(usize, &SharedString)> {
        let hint = self.hint.as_ref().filter(|_| focused && !self.locked())?;
        let buffer = self.editor.buffer();
        let [only] = self.editor.selections() else {
            return None;
        };
        let line = buffer.line_of(only.head);
        let blank = buffer.line(line).is_empty() && !buffer.is_empty();
        (only.is_empty() && blank && self.room.is_none()).then_some((line, hint))
    }

    /// The lines with an empty selection's cursor on them.
    pub(super) fn cursor_lines(&self) -> Vec<usize> {
        let buffer = self.editor.buffer();
        self.editor
            .selections()
            .iter()
            .filter(|s| s.is_empty())
            .map(|s| buffer.line_of(s.head))
            .collect()
    }

    /// Rebuilds the rows that aren't text: the room first, then the
    /// lines the proposal removed.
    fn regroup(&mut self) {
        let mut groups: Vec<(usize, Vec<Ghost>)> = Vec::new();
        if let Some(room) = &self.room {
            groups.push((room.line, vec![Ghost::Blank; room.rows]));
        }
        if let Some(proposal) = &self.proposal {
            // The rows are drawn from these; a few short lines.
            groups.extend(proposal.removed.iter().cloned());
        }
        // Stable: at one line, the room stays above the removed lines.
        groups.sort_by_key(|(before, _)| *before);
        self.rows = Rows { groups };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_put_ghosts_between_lines() {
        let rows = Rows {
            groups: vec![
                (1, vec![Ghost::Blank, Ghost::Blank]),
                (3, vec![Ghost::Removed("x".into())]),
            ],
        };
        // Lines 0..4: 0, blank, blank, 1, 2, x, 3.
        assert_eq!(rows.row_of(0), 0);
        assert_eq!(rows.row_of(1), 3);
        assert_eq!(rows.row_of(3), 6);
        assert_eq!(rows.first_before(1), 1);
        assert_eq!(rows.at(1, 4), Some(Row::Ghost(&Ghost::Blank)));
        assert_eq!(rows.at(4, 4), Some(Row::Line(2)));
        assert_eq!(rows.at(5, 4), Some(Row::Ghost(&Ghost::Removed("x".into()))));
        assert_eq!(rows.at(6, 4), Some(Row::Line(3)));
        assert_eq!(rows.at(7, 4), None);
        assert_eq!(rows.line_near(1, 4), 1);
        assert_eq!(rows.line_near(5, 4), 3);
        assert_eq!(rows.ghosts(), 3);
    }

    #[test]
    fn a_change_marks_added_lines_and_keeps_removed_ones_in_place() {
        let (added, removed) = marks(
            "SELECT *\nFROM orders\nLIMIT 10",
            "SELECT *\nFROM orders\nWHERE paid\nLIMIT 50",
            4,
        );
        assert_eq!(added, [6, 7]);
        // The line taken out shows above the lines that replace it.
        assert_eq!(removed, [(6, vec![Ghost::Removed("LIMIT 10".into())])]);
        let (added, removed) = marks("SELECT 1\nSELECT 2", "SELECT 2", 0);
        assert_eq!(added, Vec::<usize>::new());
        assert_eq!(removed, [(0, vec![Ghost::Removed("SELECT 1".into())])]);
    }
}
