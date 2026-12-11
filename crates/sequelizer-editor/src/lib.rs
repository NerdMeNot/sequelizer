//! The SQL editor's model: the text, the cursors, undo, and every editing
//! command, with no UI. The view in the app draws this and turns keys,
//! mouse and macOS text input into these calls.
//!
//! Offsets are bytes into the text, always on character boundaries.
//! Several cursors are first-class: every command acts on each.

mod buffer;
pub mod diff;
mod history;
mod selection;
pub mod text;

use std::ops::Range;

pub use buffer::{Buffer, LineEnding, LinesChanged};
pub use history::EditKind;
pub use selection::Selection;

use history::{Change, History};

/// How the editor indents and pairs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub tab_size: usize,
    /// Tab inserts spaces.
    pub insert_spaces: bool,
    /// Typing `(` adds `)`, and the like.
    pub auto_pairs: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            tab_size: 4,
            insert_spaces: true,
            auto_pairs: true,
        }
    }
}

/// Where a cursor moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    Up,
    Down,
    WordLeft,
    WordRight,
    /// First non-blank character, then column 0.
    LineStart,
    LineEnd,
    DocStart,
    DocEnd,
    /// Up by this many lines.
    PageUp(usize),
    PageDown(usize),
}

/// A replacement for one cursor: `range` becomes `text`, and the cursor
/// lands at `select`, counted from where `text` starts.
struct Plan {
    range: Range<usize>,
    text: String,
    select: Range<usize>,
}

/// The editor's state.
#[derive(Debug, Clone)]
pub struct Editor {
    buffer: Buffer,
    selections: Vec<Selection>,
    history: History,
    changes: Vec<LinesChanged>,
    marked: Option<Range<usize>>,
    /// Whether cmd-d is matching whole words (it started from a cursor).
    whole_word: bool,
    revision: u64,
    pub settings: Settings,
}

impl Default for Editor {
    fn default() -> Self {
        Self::new("")
    }
}

impl Editor {
    #[must_use]
    pub fn new(text: &str) -> Self {
        Self {
            buffer: Buffer::new(text),
            selections: vec![Selection::cursor(0)],
            history: History::default(),
            changes: Vec::new(),
            marked: None,
            whole_word: false,
            revision: 0,
            settings: Settings::default(),
        }
    }

    #[must_use]
    pub fn with_settings(self, settings: Settings) -> Self {
        Self { settings, ..self }
    }

    #[must_use]
    pub const fn buffer(&self) -> &Buffer {
        &self.buffer
    }

    #[must_use]
    pub fn text(&self) -> &str {
        self.buffer.text()
    }

    /// Sorted, non-overlapping, never empty.
    #[must_use]
    pub fn selections(&self) -> &[Selection] {
        &self.selections
    }

    /// The selection the view scrolls to: the last one.
    #[must_use]
    pub fn newest(&self) -> Selection {
        self.selections
            .last()
            .copied()
            .unwrap_or(Selection::cursor(0))
    }

    /// Text being composed by an input method, shown underlined.
    #[must_use]
    pub fn marked_range(&self) -> Option<Range<usize>> {
        self.marked.clone()
    }

    /// Changes the text since anything last looked. Bumped on every edit.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// The lines each edit touched since the last call, in order.
    pub fn take_changes(&mut self) -> Vec<LinesChanged> {
        std::mem::take(&mut self.changes)
    }

    // ----- the one way text changes -----

    /// Applies non-overlapping replacements in one batch and returns where
    /// each one's new text ended up, in the order given (sorted by start).
    fn edit(
        &mut self,
        mut edits: Vec<(Range<usize>, String)>,
        kind: EditKind,
        typed: Option<char>,
    ) -> Vec<Range<usize>> {
        edits.sort_by_key(|(r, _)| (r.start, r.end));
        // Cursors on the same line can ask for the same edit twice.
        edits.dedup_by(|b, a| b.0.start < a.0.end || b.0 == a.0);
        let before = self.selections.clone();
        let (changes, _) =
            edits
                .into_iter()
                .fold((Vec::new(), 0_isize), |(mut out, shift), (range, text)| {
                    let start = self.buffer.clamp(range.start);
                    let end = self.buffer.clamp(range.end).max(start);
                    let new_start = offset_by(start, shift);
                    let change = Change {
                        old_range: start..end,
                        new_range: new_start..new_start + text.len(),
                        old_text: self.buffer.slice(start..end).into(),
                        new_text: text.into(),
                    };
                    let shift = shift + len_diff(change.new_text.len(), end - start);
                    out.push(change);
                    (out, shift)
                });
        let new_ranges = changes.iter().map(|c| c.new_range.clone()).collect();
        let real: Vec<Change> = changes
            .into_iter()
            .filter(|c| !(c.old_range.is_empty() && c.new_text.is_empty()))
            .collect();
        if real.is_empty() {
            return new_ranges;
        }
        for change in real.iter().rev() {
            let lines = self
                .buffer
                .replace(change.old_range.clone(), &change.new_text);
            self.changes.push(lines);
        }
        self.history.record(real, kind, &before, typed);
        self.marked = None;
        self.revision += 1;
        new_ranges
    }

    /// One [`Plan`] per cursor, applied as one batch.
    fn apply(
        &mut self,
        kind: EditKind,
        typed: Option<char>,
        plan: impl Fn(&Self, usize, &Selection) -> Plan,
    ) {
        let plans: Vec<Plan> = self
            .selections
            .iter()
            .enumerate()
            .map(|(i, s)| plan(self, i, s))
            .collect();
        let selects: Vec<Range<usize>> = plans.iter().map(|p| p.select.clone()).collect();
        let starts = self.edit(
            plans.into_iter().map(|p| (p.range, p.text)).collect(),
            kind,
            typed,
        );
        let selections = starts
            .iter()
            .zip(selects)
            .map(|(at, select)| Selection::new(at.start + select.start, at.start + select.end))
            .collect();
        self.set_selections_after_edit(selections);
    }

    fn set_selections_after_edit(&mut self, selections: Vec<Selection>) {
        self.selections = selection::normalize(
            selections
                .into_iter()
                .map(|s| Selection::new(self.buffer.clamp(s.anchor), self.buffer.clamp(s.head)))
                .collect(),
        );
        self.history.set_after(&self.selections);
    }

    /// Replaces the cursors (a click, a drag, a search result).
    pub fn set_selections(&mut self, selections: Vec<Selection>) {
        self.history.seal();
        self.marked = None;
        self.selections = selection::normalize(
            selections
                .into_iter()
                .map(|s| Selection {
                    anchor: self.buffer.clamp(s.anchor),
                    head: self.buffer.clamp(s.head),
                    goal: s.goal,
                })
                .collect(),
        );
    }

    // ----- typing -----

    /// Text typed at every cursor, with brackets and quotes paired.
    pub fn type_text(&mut self, text: &str) {
        let single = {
            let mut chars = text.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Some(c),
                _ => None,
            }
        };
        if text == "\n" {
            self.newline();
            return;
        }
        let pairs = self.settings.auto_pairs;
        let kind = if single.is_some() {
            EditKind::Typing
        } else {
            EditKind::Other
        };
        self.apply(kind, single, |editor, _, s| match single {
            Some(c) if pairs => editor.paired(s, c),
            _ => plain(s, text),
        });
    }

    fn paired(&self, s: &Selection, c: char) -> Plan {
        let next = self.buffer.char_at(s.head);
        let prev = self.buffer.char_before(s.start());
        let close = closing(c);
        let is_quote = c == '\'' || c == '"';
        // Typing the closing character that is already there steps over it.
        if s.is_empty() && next == Some(c) && (is_quote || matches!(c, ')' | ']' | '}')) {
            return Plan {
                range: s.head..s.head,
                text: String::new(),
                select: 1..1,
            };
        }
        let Some(close) = close else {
            return plain(s, c.encode_utf8(&mut [0; 4]));
        };
        if !s.is_empty() {
            // Wrap the selection, and keep it selected.
            let inner = self.buffer.slice(s.range());
            return Plan {
                range: s.range(),
                text: format!("{c}{inner}{close}"),
                select: 1..1 + inner.len(),
            };
        }
        let next_ok =
            next.is_none_or(|n| n.is_whitespace() || matches!(n, ')' | ']' | '}' | ',' | ';'));
        let prev_ok = !is_quote || prev.is_none_or(|p| !text::is_word(p) && p != c);
        if next_ok && prev_ok {
            Plan {
                range: s.range(),
                text: format!("{c}{close}"),
                select: 1..1,
            }
        } else {
            plain(s, c.encode_utf8(&mut [0; 4]))
        }
    }

    /// Enter: keeps the line's indent, and opens a block inside brackets.
    pub fn newline(&mut self) {
        let unit = self.indent_unit();
        self.apply(EditKind::Typing, Some('\n'), |editor, _, s| {
            let line = editor.buffer.line_of(s.start());
            let line_start = editor.buffer.line_start(line);
            let line_text = editor.buffer.line(line);
            let indent_len = line_text
                .len()
                .saturating_sub(line_text.trim_start_matches([' ', '\t']).len())
                .min(s.start() - line_start);
            let indent = line_text.get(..indent_len).unwrap_or("");
            let before = editor.buffer.slice(line_start..s.start()).trim_end();
            let after = editor.buffer.char_at(s.end());
            if before.ends_with('(') && after == Some(')') {
                let text = format!("\n{indent}{unit}\n{indent}");
                let at = 1 + indent.len() + unit.len();
                Plan {
                    range: s.range(),
                    text,
                    select: at..at,
                }
            } else {
                let extra = if before.ends_with('(') {
                    unit.as_str()
                } else {
                    ""
                };
                let text = format!("\n{indent}{extra}");
                let at = text.len();
                Plan {
                    range: s.range(),
                    text,
                    select: at..at,
                }
            }
        });
    }

    fn indent_unit(&self) -> String {
        if self.settings.insert_spaces {
            " ".repeat(self.settings.tab_size)
        } else {
            "\t".to_owned()
        }
    }

    // ----- deleting -----

    /// Backspace: a selection, an empty pair, back to the last indent stop
    /// in leading spaces, or one character.
    pub fn backspace(&mut self) {
        let tab = self.settings.tab_size.max(1);
        self.apply(EditKind::Deleting, None, |editor, _, s| {
            if !s.is_empty() {
                return delete(s.range());
            }
            let head = s.head;
            let prev = editor.buffer.char_before(head);
            let next = editor.buffer.char_at(head);
            if let (Some(p), Some(n)) = (prev, next)
                && closing(p) == Some(n)
            {
                return delete(head - p.len_utf8()..head + n.len_utf8());
            }
            let line_start = editor.buffer.line_start(editor.buffer.line_of(head));
            let before = editor.buffer.slice(line_start..head);
            if !before.is_empty() && before.chars().all(|c| c == ' ') {
                let width = before.len();
                let stop = (width - 1) / tab * tab;
                return delete(line_start + stop..head);
            }
            delete(text::previous_boundary(editor.buffer.text(), head)..head)
        });
    }

    /// Forward delete.
    pub fn delete(&mut self) {
        self.apply(EditKind::Deleting, None, |editor, _, s| {
            if s.is_empty() {
                delete(s.head..text::next_boundary(editor.buffer.text(), s.head))
            } else {
                delete(s.range())
            }
        });
    }

    /// Option-backspace.
    pub fn delete_word_left(&mut self) {
        self.apply(EditKind::Other, None, |editor, _, s| {
            if s.is_empty() {
                delete(text::word_start(editor.buffer.text(), s.head)..s.head)
            } else {
                delete(s.range())
            }
        });
    }

    /// Option-delete.
    pub fn delete_word_right(&mut self) {
        self.apply(EditKind::Other, None, |editor, _, s| {
            if s.is_empty() {
                delete(s.head..text::word_end(editor.buffer.text(), s.head))
            } else {
                delete(s.range())
            }
        });
    }

    /// Cmd-backspace: to the start of the line (or join with the line above).
    pub fn delete_to_line_start(&mut self) {
        self.apply(EditKind::Other, None, |editor, _, s| {
            if !s.is_empty() {
                return delete(s.range());
            }
            let start = editor.buffer.line_start(editor.buffer.line_of(s.head));
            if start == s.head {
                delete(text::previous_boundary(editor.buffer.text(), s.head)..s.head)
            } else {
                delete(start..s.head)
            }
        });
    }

    // ----- moving -----

    /// Moves every cursor; with `select`, extends each selection instead.
    pub fn move_cursors(&mut self, motion: Motion, select: bool) {
        self.history.seal();
        self.marked = None;
        self.whole_word = false;
        let moved = self
            .selections
            .iter()
            .map(|s| self.moved(s, motion, select))
            .collect();
        self.selections = selection::normalize(moved);
    }

    fn moved(&self, s: &Selection, motion: Motion, select: bool) -> Selection {
        let text = self.buffer.text();
        // Left and right on a selection collapse it to that side.
        if !select && !s.is_empty() {
            match motion {
                Motion::Left => return Selection::cursor(s.start()),
                Motion::Right => return Selection::cursor(s.end()),
                _ => {}
            }
        }
        let (head, goal) = match motion {
            Motion::Left => (text::previous_boundary(text, s.head), None),
            Motion::Right => (text::next_boundary(text, s.head), None),
            Motion::WordLeft => (text::word_start(text, s.head), None),
            Motion::WordRight => (text::word_end(text, s.head), None),
            Motion::LineStart => (self.smart_home(s.head), None),
            Motion::LineEnd => (self.buffer.line_end(self.buffer.line_of(s.head)), None),
            Motion::DocStart => (0, None),
            Motion::DocEnd => (self.buffer.len(), None),
            Motion::Up => self.vertical(s, -1),
            Motion::Down => self.vertical(s, 1),
            Motion::PageUp(n) => self.vertical(s, -isize::try_from(n).unwrap_or(isize::MAX)),
            Motion::PageDown(n) => self.vertical(s, isize::try_from(n).unwrap_or(isize::MAX)),
        };
        let anchor = if select { s.anchor } else { head };
        Selection { anchor, head, goal }
    }

    fn smart_home(&self, head: usize) -> usize {
        let line = self.buffer.line_of(head);
        let start = self.buffer.line_start(line);
        let text = self.buffer.line(line);
        let first = start + (text.len() - text.trim_start_matches([' ', '\t']).len());
        if head == first { start } else { first }
    }

    fn vertical(&self, s: &Selection, lines: isize) -> (usize, Option<usize>) {
        let tab = self.settings.tab_size.max(1);
        let (line, column) = self.buffer.point(s.head);
        let goal = s
            .goal
            .unwrap_or_else(|| text::display_column(self.buffer.line(line), column, tab));
        let target = line.checked_add_signed(lines);
        match target {
            None => (0, Some(goal)),
            Some(t) if t >= self.buffer.line_count() => (self.buffer.len(), Some(goal)),
            Some(t) => {
                let line_text = self.buffer.line(t);
                (
                    self.buffer.line_start(t) + text::column_for_display(line_text, goal, tab),
                    Some(goal),
                )
            }
        }
    }

    // ----- selecting -----

    pub fn select_all(&mut self) {
        self.set_selections(vec![Selection::new(0, self.buffer.len())]);
    }

    /// Escape: back to one cursor, the newest.
    pub fn single_cursor(&mut self) {
        let newest = self.newest();
        self.set_selections(vec![newest]);
    }

    /// A click: one cursor at `offset`.
    pub fn click(&mut self, offset: usize) {
        self.set_selections(vec![Selection::cursor(offset)]);
    }

    /// Shift-click or drag: the newest selection reaches to `offset`.
    pub fn extend_to(&mut self, offset: usize) {
        let newest = self.newest();
        self.set_selections(vec![Selection::new(newest.anchor, offset)]);
    }

    /// Option-click: another cursor.
    pub fn add_cursor(&mut self, offset: usize) {
        let mut all = self.selections.clone();
        all.push(Selection::cursor(offset));
        self.set_selections(all);
    }

    /// Double-click.
    pub fn select_word_at(&mut self, offset: usize) {
        let word = text::word_at(self.buffer.text(), self.buffer.clamp(offset));
        self.set_selections(vec![Selection::new(word.start, word.end)]);
    }

    /// Triple-click, or cmd-l: whole lines, including their line ends.
    pub fn select_lines(&mut self) {
        let lines = self
            .selections
            .iter()
            .map(|s| {
                let (first, last) = self.lines_of(s);
                Selection::new(
                    self.buffer.line_start(first),
                    self.buffer.line_start(last + 1),
                )
            })
            .collect();
        self.set_selections(lines);
    }

    /// Option-cmd-up/down: a cursor on the line above or below each one.
    pub fn add_cursor_vertically(&mut self, down: bool) {
        let step = if down { 1 } else { -1 };
        let extra: Vec<Selection> = self
            .selections
            .iter()
            .filter_map(|s| {
                let (line, _) = self.buffer.point(s.head);
                let target = line.checked_add_signed(step)?;
                (target < self.buffer.line_count()).then(|| {
                    let (head, goal) = self.vertical(s, step);
                    Selection {
                        anchor: head,
                        head,
                        goal,
                    }
                })
            })
            .collect();
        let mut all = self.selections.clone();
        all.extend(extra);
        self.set_selections(all);
    }

    /// Cmd-d: the word under the cursor, then each next match of the
    /// newest selection, wrapping around.
    pub fn select_next_occurrence(&mut self) {
        let newest = self.newest();
        let text = self.buffer.text();
        if newest.is_empty() {
            let word = text::word_at(text, newest.head);
            if word.is_empty() {
                return;
            }
            let mut all = self.selections.clone();
            all.retain(|s| *s != newest);
            all.push(Selection::new(word.start, word.end));
            self.set_selections(all);
            self.whole_word = true;
            return;
        }
        let needle = self.buffer.slice(newest.range());
        let whole = self.whole_word;
        let is_match = |at: usize| {
            let end = at + needle.len();
            !whole
                || (text
                    .get(..at)
                    .and_then(|h| h.chars().next_back())
                    .is_none_or(|c| !text::is_word(c))
                    && text
                        .get(end..)
                        .and_then(|t| t.chars().next())
                        .is_none_or(|c| !text::is_word(c)))
        };
        let taken = |at: usize| self.selections.iter().any(|s| s.start() == at);
        let after = text
            .match_indices(needle)
            .map(|(i, _)| i)
            .filter(|&i| i >= newest.end() && is_match(i) && !taken(i));
        let wrapped = text
            .match_indices(needle)
            .map(|(i, _)| i)
            .filter(|&i| i < newest.start() && is_match(i) && !taken(i));
        if let Some(at) = after.chain(wrapped).next() {
            let mut all = self.selections.clone();
            all.push(Selection::new(at, at + needle.len()));
            self.set_selections(all);
            self.whole_word = whole;
        }
    }

    // ----- lines -----

    /// The first and last line a selection covers; a selection ending at
    /// the start of a line does not cover that line.
    fn lines_of(&self, s: &Selection) -> (usize, usize) {
        let first = self.buffer.line_of(s.start());
        let last = self.buffer.line_of(s.end());
        let last = if !s.is_empty() && last > first && self.buffer.line_start(last) == s.end() {
            last - 1
        } else {
            last
        };
        (first, last)
    }

    /// Every line any selection covers, once, in order.
    fn covered_lines(&self) -> Vec<usize> {
        let mut lines: Vec<usize> = self
            .selections
            .iter()
            .flat_map(|s| {
                let (first, last) = self.lines_of(s);
                first..=last
            })
            .collect();
        lines.dedup();
        lines
    }

    /// Edits at line starts, then the cursors follow the text they were on.
    fn edit_lines(&mut self, edits: Vec<(Range<usize>, String)>) {
        let mapped: Vec<(Range<usize>, usize)> =
            edits.iter().map(|(r, t)| (r.clone(), t.len())).collect();
        let before = self.selections.clone();
        self.edit(edits, EditKind::Other, None);
        let after = before
            .iter()
            .map(|s| {
                let (anchor_bias, head_bias) = if s.is_empty() {
                    (true, true)
                } else {
                    (s.is_reversed(), !s.is_reversed())
                };
                Selection::new(
                    map_offset(&mapped, s.anchor, anchor_bias),
                    map_offset(&mapped, s.head, head_bias),
                )
            })
            .collect();
        self.set_selections_after_edit(after);
    }

    /// Tab: indents every covered line when a selection spans lines,
    /// otherwise inserts spaces to the next tab stop.
    pub fn tab(&mut self) {
        let spans_lines = self.selections.iter().any(|s| {
            let (first, last) = self.lines_of(s);
            first != last
        });
        if spans_lines {
            self.indent();
            return;
        }
        let tab = self.settings.tab_size.max(1);
        let spaces = self.settings.insert_spaces;
        self.apply(EditKind::Other, None, |editor, _, s| {
            if !spaces {
                return plain(s, "\t");
            }
            let (line, column) = editor.buffer.point(s.start());
            let col = text::display_column(editor.buffer.line(line), column, tab);
            plain(s, &" ".repeat(tab - col % tab))
        });
    }

    pub fn indent(&mut self) {
        let unit = self.indent_unit();
        let edits = self
            .covered_lines()
            .into_iter()
            .filter(|&l| !self.buffer.line(l).is_empty())
            .map(|l| {
                let at = self.buffer.line_start(l);
                (at..at, unit.clone())
            })
            .collect();
        self.edit_lines(edits);
    }

    /// Shift-tab: removes up to one indent from each covered line.
    pub fn outdent(&mut self) {
        let tab = self.settings.tab_size.max(1);
        let edits = self
            .covered_lines()
            .into_iter()
            .filter_map(|l| {
                let line = self.buffer.line(l);
                let n = if line.starts_with('\t') {
                    1
                } else {
                    line.chars().take(tab).take_while(|&c| c == ' ').count()
                };
                let at = self.buffer.line_start(l);
                (n > 0).then(|| (at..at + n, String::new()))
            })
            .collect();
        self.edit_lines(edits);
    }

    /// Cmd-/: comments every covered line with `-- `, or uncomments them
    /// if every non-blank one is already commented.
    pub fn toggle_comment(&mut self) {
        let lines: Vec<usize> = self
            .covered_lines()
            .into_iter()
            .filter(|&l| !self.buffer.line(l).trim().is_empty())
            .collect();
        let indent_of = |l: usize| {
            let line = self.buffer.line(l);
            line.len() - line.trim_start_matches([' ', '\t']).len()
        };
        let commented = !lines.is_empty()
            && lines
                .iter()
                .all(|&l| self.buffer.line(l).trim_start().starts_with("--"));
        let edits = if commented {
            lines
                .iter()
                .map(|&l| {
                    let at = self.buffer.line_start(l) + indent_of(l);
                    let rest = self.buffer.line(l).get(indent_of(l)..).unwrap_or("");
                    let n = if rest.starts_with("-- ") { 3 } else { 2 };
                    (at..at + n, String::new())
                })
                .collect()
        } else {
            let column = lines.iter().map(|&l| indent_of(l)).min().unwrap_or(0);
            lines
                .iter()
                .map(|&l| {
                    let at = self.buffer.line_start(l) + column;
                    (at..at, "-- ".to_owned())
                })
                .collect()
        };
        self.edit_lines(edits);
    }

    /// Groups of touching covered lines, as (first, last).
    fn line_blocks(&self) -> Vec<(usize, usize)> {
        self.selections.iter().map(|s| self.lines_of(s)).fold(
            Vec::<(usize, usize)>::new(),
            |mut blocks, (first, last)| {
                match blocks.last_mut() {
                    Some(block) if first <= block.1 + 1 => block.1 = block.1.max(last),
                    _ => blocks.push((first, last)),
                }
                blocks
            },
        )
    }

    /// Option-up/down: moves the covered lines past their neighbour.
    pub fn move_lines(&mut self, down: bool) {
        let blocks = self.line_blocks();
        let last_line = self.buffer.line_count() - 1;
        if blocks
            .iter()
            .any(|&(first, last)| if down { last >= last_line } else { first == 0 })
        {
            return;
        }
        let mut edits = Vec::new();
        let mut shifts = Vec::new();
        for &(first, last) in &blocks {
            let block = self
                .buffer
                .slice(self.buffer.line_start(first)..self.buffer.line_end(last));
            let (other_line, range) = if down {
                (
                    last + 1,
                    self.buffer.line_start(first)..self.buffer.line_end(last + 1),
                )
            } else {
                (
                    first - 1,
                    self.buffer.line_start(first - 1)..self.buffer.line_end(last),
                )
            };
            let other = self.buffer.line(other_line);
            let text = if down {
                format!("{other}\n{block}")
            } else {
                format!("{block}\n{other}")
            };
            shifts.push((range.clone(), other.len() + 1));
            edits.push((range, text));
        }
        let before = self.selections.clone();
        self.edit(edits, EditKind::Other, None);
        let moved = before
            .iter()
            .map(|s| {
                let by = shifts
                    .iter()
                    .find(|(r, _)| r.contains(&s.start()) || r.end == s.start())
                    .map_or(0, |&(_, n)| n);
                let shift = |o: usize| if down { o + by } else { o.saturating_sub(by) };
                Selection::new(shift(s.anchor), shift(s.head))
            })
            .collect();
        self.set_selections_after_edit(moved);
    }

    /// Shift-option-down: copies the covered lines below themselves.
    pub fn duplicate_lines(&mut self) {
        let blocks = self.line_blocks();
        let edits: Vec<(Range<usize>, String)> = blocks
            .iter()
            .map(|&(first, last)| {
                let end = self.buffer.line_end(last);
                let block = self.buffer.slice(self.buffer.line_start(first)..end);
                (end..end, format!("\n{block}"))
            })
            .collect();
        let shifts: Vec<(usize, usize, usize)> = blocks
            .iter()
            .map(|&(first, last)| {
                let start = self.buffer.line_start(first);
                let end = self.buffer.line_end(last);
                (start, end, end - start + 1)
            })
            .collect();
        let before = self.selections.clone();
        self.edit(edits, EditKind::Other, None);
        // Earlier blocks' copies push later ones down too.
        let moved = before
            .iter()
            .map(|s| {
                let by: usize = shifts
                    .iter()
                    .filter(|&&(start, _, _)| start <= s.start())
                    .map(|&(_, _, n)| n)
                    .sum();
                Selection::new(s.anchor + by, s.head + by)
            })
            .collect();
        self.set_selections_after_edit(moved);
    }

    /// Cmd-shift-k: removes the covered lines.
    pub fn delete_lines(&mut self) {
        let last_line = self.buffer.line_count() - 1;
        let edits = self
            .line_blocks()
            .into_iter()
            .map(|(first, last)| {
                let range = if last < last_line {
                    self.buffer.line_start(first)..self.buffer.line_start(last + 1)
                } else if first > 0 {
                    self.buffer.line_end(first - 1)..self.buffer.len()
                } else {
                    0..self.buffer.len()
                };
                (range, String::new())
            })
            .collect();
        let starts = self.edit(edits, EditKind::Other, None);
        let cursors = starts
            .into_iter()
            .map(|r| Selection::cursor(r.start))
            .collect();
        self.set_selections_after_edit(cursors);
    }

    // ----- clipboard -----

    /// What cmd-c copies, and whether it is whole lines (nothing was
    /// selected, so the cursors' lines are copied).
    #[must_use]
    pub fn copy(&self) -> (String, bool) {
        if self.selections.iter().all(Selection::is_empty) {
            let lines = self
                .covered_lines()
                .into_iter()
                .fold(String::new(), |mut out, l| {
                    out.push_str(self.buffer.line(l));
                    out.push('\n');
                    out
                });
            (lines, true)
        } else {
            let parts: Vec<&str> = self
                .selections
                .iter()
                .filter(|s| !s.is_empty())
                .map(|s| self.buffer.slice(s.range()))
                .collect();
            (parts.join("\n"), false)
        }
    }

    /// Cmd-x: copies, then removes what was copied.
    pub fn cut(&mut self) -> (String, bool) {
        let copied = self.copy();
        if copied.1 {
            self.delete_lines();
        } else {
            self.apply(EditKind::Other, None, |_, _, s| delete(s.range()));
        }
        copied
    }

    /// Cmd-v. Whole lines go above the cursor's line; one line per cursor
    /// when the counts match; otherwise the text at every cursor.
    pub fn paste(&mut self, text: &str, whole_lines: bool) {
        let text = text.replace("\r\n", "\n");
        if whole_lines && self.selections.iter().all(Selection::is_empty) {
            let lines: Vec<&str> = text.split_inclusive('\n').collect();
            let per_cursor = lines.len() == self.selections.len() && lines.len() > 1;
            let edits = self
                .selections
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let at = self.buffer.line_start(self.buffer.line_of(s.head));
                    let piece = if per_cursor {
                        lines.get(i).copied().unwrap_or("")
                    } else {
                        text.as_str()
                    };
                    (at..at, piece.to_owned())
                })
                .collect::<Vec<_>>();
            let mapped: Vec<(Range<usize>, usize)> =
                edits.iter().map(|(r, t)| (r.clone(), t.len())).collect();
            let before = self.selections.clone();
            self.edit(edits, EditKind::Other, None);
            let after = before
                .iter()
                .map(|s| Selection::cursor(map_offset(&mapped, s.head, true)))
                .collect();
            self.set_selections_after_edit(after);
            return;
        }
        let pieces: Vec<&str> = text.split('\n').collect();
        let per_cursor = self.selections.len() > 1 && pieces.len() == self.selections.len();
        self.apply(EditKind::Other, None, |_, i, s| {
            let piece = if per_cursor {
                pieces.get(i).copied().unwrap_or("")
            } else {
                text.as_str()
            };
            plain(s, piece)
        });
    }

    // ----- undo -----

    pub fn undo(&mut self) -> bool {
        let Some(transaction) = self.history.pop_undo() else {
            return false;
        };
        for batch in transaction.batches.iter().rev() {
            for change in batch.iter().rev() {
                let lines = self
                    .buffer
                    .replace(change.new_range.clone(), &change.old_text);
                self.changes.push(lines);
            }
        }
        // The step keeps its cursors for redo; the editor gets a copy.
        self.selections.clone_from(&transaction.before);
        self.history.push_redo(transaction);
        self.marked = None;
        self.revision += 1;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(transaction) = self.history.pop_redo() else {
            return false;
        };
        for batch in &transaction.batches {
            for change in batch.iter().rev() {
                let lines = self
                    .buffer
                    .replace(change.old_range.clone(), &change.new_text);
                self.changes.push(lines);
            }
        }
        // The step keeps its cursors for undo; the editor gets a copy.
        self.selections.clone_from(&transaction.after);
        self.history.push_undo(transaction);
        self.marked = None;
        self.revision += 1;
        true
    }

    // ----- input methods -----

    /// macOS text input replacing a range (UTF-16) or, without one, the
    /// text being composed, else every selection.
    pub fn replace_text_in_range(&mut self, utf16: Option<Range<usize>>, text: &str) {
        let range = utf16
            .map(|r| self.buffer.from_utf16(r.start)..self.buffer.from_utf16(r.end))
            .or_else(|| self.marked.clone());
        match range {
            Some(range) => {
                let starts = self.edit(
                    vec![(range, text.to_owned())],
                    EditKind::Typing,
                    text.chars().next(),
                );
                let at = starts.first().map_or(0, |r| r.end);
                self.set_selections_after_edit(vec![Selection::cursor(at)]);
                self.marked = None;
            }
            None => self.type_text(text),
        }
    }

    /// macOS text input composing (for example Japanese, or option-e then
    /// e): the composed text is marked until it is committed.
    pub fn replace_and_mark(
        &mut self,
        utf16: Option<Range<usize>>,
        text: &str,
        selected_utf16: Option<Range<usize>>,
    ) {
        let range = utf16
            .map(|r| self.buffer.from_utf16(r.start)..self.buffer.from_utf16(r.end))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.newest().range());
        let starts = self.edit(vec![(range, text.to_owned())], EditKind::Other, None);
        let Some(new) = starts.first().cloned() else {
            return;
        };
        let cursor = selected_utf16.map_or(new.end, |r| {
            let within = text.encode_utf16().take(r.end).collect::<Vec<_>>();
            new.start + String::from_utf16_lossy(&within).len()
        });
        self.set_selections_after_edit(vec![Selection::cursor(cursor)]);
        self.marked = (!text.is_empty()).then_some(new);
    }

    pub fn unmark(&mut self) {
        self.marked = None;
    }
}

fn plain(s: &Selection, text: &str) -> Plan {
    Plan {
        range: s.range(),
        text: text.to_owned(),
        select: text.len()..text.len(),
    }
}

const fn delete(range: Range<usize>) -> Plan {
    Plan {
        range,
        text: String::new(),
        select: 0..0,
    }
}

const fn closing(c: char) -> Option<char> {
    match c {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        '\'' => Some('\''),
        '"' => Some('"'),
        _ => None,
    }
}

fn offset_by(offset: usize, shift: isize) -> usize {
    offset.checked_add_signed(shift).unwrap_or(0)
}

fn len_diff(new: usize, old: usize) -> isize {
    let new = isize::try_from(new).unwrap_or(isize::MAX);
    let old = isize::try_from(old).unwrap_or(isize::MAX);
    new - old
}

/// Where `offset` is after edits given as (old range, new length), sorted.
/// `right` decides which side of an insertion at exactly `offset` it ends.
fn map_offset(edits: &[(Range<usize>, usize)], offset: usize, right: bool) -> usize {
    let shift = edits
        .iter()
        .take_while(|(r, _)| r.start < offset || (r.start == offset && right))
        .fold(0_isize, |shift, (r, len)| {
            if r.end <= offset || r.is_empty() {
                shift + len_diff(*len, r.len())
            } else {
                // Inside a removed range: land at its start.
                shift + len_diff(0, offset - r.start)
            }
        });
    offset_by(offset, shift)
}
