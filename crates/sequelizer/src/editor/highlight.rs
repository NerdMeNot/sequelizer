//! Highlighting kept per line, re-lexed only where an edit reached.
//!
//! Each line remembers the lexer state it started in (inside a block
//! comment, a dollar quote...). After an edit, lines are re-lexed from the
//! first changed one until a line starts in the same state as before: from
//! there on nothing can have changed.

use std::ops::Range;

use sequelizer_editor::{Buffer, LinesChanged};
use sequelizer_sql::{Dialect, Highlight, LineState};

#[derive(Debug, Clone)]
struct Lexed {
    start: LineState,
    spans: Vec<(Range<usize>, Highlight)>,
    end: LineState,
}

#[derive(Debug)]
pub struct Highlights {
    dialect: Dialect,
    /// `None`: needs lexing.
    lines: Vec<Option<Lexed>>,
}

impl Highlights {
    pub fn new(dialect: Dialect, buffer: &Buffer) -> Self {
        let mut highlights = Self {
            dialect,
            lines: vec![None; buffer.line_count()],
        };
        highlights.relex(buffer);
        highlights
    }

    /// The spans of `line`, as byte ranges within it.
    pub fn spans(&self, line: usize) -> &[(Range<usize>, Highlight)] {
        self.lines
            .get(line)
            .and_then(Option::as_ref)
            .map_or(&[], |l| l.spans.as_slice())
    }

    /// Follows the editor's line changes, then re-lexes what they touched.
    pub fn apply(&mut self, changes: &[LinesChanged], buffer: &Buffer) {
        for change in changes {
            let start = change.start.min(self.lines.len());
            let end = (change.start + change.removed).min(self.lines.len());
            self.lines
                .splice(start..end, std::iter::repeat_n(None, change.inserted));
        }
        // The editor's count is the truth; this only guards against drift.
        self.lines.resize(buffer.line_count(), None);
        self.relex(buffer);
    }

    fn relex(&mut self, buffer: &Buffer) {
        let Some(mut line) = self.lines.iter().position(Option::is_none) else {
            return;
        };
        let mut state = self.end_of(line.checked_sub(1));
        loop {
            let up_to_date = match self.lines.get(line) {
                None => return,
                Some(Some(lexed)) => lexed.start == state,
                Some(None) => false,
            };
            if up_to_date {
                // Nothing changes from here until the next line that needs lexing.
                let Some(gap) = self.lines.iter().skip(line).position(Option::is_none) else {
                    return;
                };
                line += gap;
                state = self.end_of(line.checked_sub(1));
                continue;
            }
            let (spans, end) = sequelizer_sql::lex_line(self.dialect, buffer.line(line), &state);
            if let Some(slot) = self.lines.get_mut(line) {
                *slot = Some(Lexed {
                    // The line keeps its end state and the next line starts in it.
                    start: std::mem::replace(&mut state, end.clone()),
                    spans,
                    end,
                });
            }
            line += 1;
        }
    }

    /// The state a line ends in; `None` (before the first line) is normal.
    fn end_of(&self, line: Option<usize>) -> LineState {
        line.and_then(|l| self.lines.get(l))
            .and_then(Option::as_ref)
            .map_or(LineState::Normal, |l| l.end.clone())
    }
}

#[cfg(test)]
mod tests {
    use sequelizer_editor::Editor;
    use sequelizer_sql::{Dialect, Highlight};

    use super::Highlights;

    /// Every line's spans, as if the whole text were lexed afresh.
    fn fresh(editor: &Editor) -> Vec<Vec<(std::ops::Range<usize>, Highlight)>> {
        let lines = Highlights::new(Dialect::Postgres, editor.buffer());
        (0..editor.buffer().line_count())
            .map(|l| lines.spans(l).to_vec())
            .collect()
    }

    fn spans(h: &Highlights, editor: &Editor) -> Vec<Vec<(std::ops::Range<usize>, Highlight)>> {
        (0..editor.buffer().line_count())
            .map(|l| h.spans(l).to_vec())
            .collect()
    }

    #[test]
    fn edits_relex_until_the_state_settles() {
        let mut editor = Editor::new("select 1;\nselect 'a';\nselect 2;\n-- end");
        let mut h = Highlights::new(Dialect::Postgres, editor.buffer());

        // Opening a block comment on line 0 must recolour every later line.
        editor.click(0);
        editor.type_text("/* ");
        h.apply(&editor.take_changes(), editor.buffer());
        assert_eq!(spans(&h, &editor), fresh(&editor));
        assert_eq!(h.spans(2).first().map(|s| s.1), Some(Highlight::Comment));

        // Closing it on line 1 brings line 2 back.
        let line_1 = editor.buffer().line_start(1);
        editor.click(line_1);
        editor.type_text("*/ ");
        h.apply(&editor.take_changes(), editor.buffer());
        assert_eq!(spans(&h, &editor), fresh(&editor));
        assert_eq!(h.spans(2).first().map(|s| s.1), Some(Highlight::Keyword));

        // Lines added and removed keep the cache in step.
        editor.newline();
        editor.type_text("select $$ x");
        editor.newline();
        h.apply(&editor.take_changes(), editor.buffer());
        assert_eq!(spans(&h, &editor), fresh(&editor));
        editor.select_all();
        editor.type_text("select 3");
        h.apply(&editor.take_changes(), editor.buffer());
        assert_eq!(spans(&h, &editor), fresh(&editor));
    }

    #[test]
    fn colours_follow_the_dialect_it_is_given() {
        // A bracketed name is one identifier in SQLite and stray punctuation
        // in PostgreSQL; a block comment left open carries to the next line
        // in both.
        let editor = Editor::new("SELECT [order id] /* open\nFROM t");
        let sqlite = Highlights::new(Dialect::Sqlite, editor.buffer());
        let postgres = Highlights::new(Dialect::Postgres, editor.buffer());
        let kind_at = |h: &Highlights, at: usize| {
            h.spans(0)
                .iter()
                .find(|(r, _)| r.contains(&at))
                .map(|s| s.1)
        };
        assert_eq!(kind_at(&sqlite, 7), Some(Highlight::Identifier));
        assert_ne!(kind_at(&postgres, 7), Some(Highlight::Identifier));
        for h in [&sqlite, &postgres] {
            assert_eq!(h.spans(1).first().map(|s| s.1), Some(Highlight::Comment));
        }
    }
}
