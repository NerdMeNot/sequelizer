//! Cursors and selections.

use std::ops::Range;

/// One cursor: `head` is where it is, `anchor` where the selection started.
/// Equal means a plain cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
    /// The display column up and down keep aiming for, across short lines.
    pub goal: Option<usize>,
}

impl Selection {
    #[must_use]
    pub const fn cursor(offset: usize) -> Self {
        Self {
            anchor: offset,
            head: offset,
            goal: None,
        }
    }

    #[must_use]
    pub const fn new(anchor: usize, head: usize) -> Self {
        Self {
            anchor,
            head,
            goal: None,
        }
    }

    #[must_use]
    pub const fn start(&self) -> usize {
        if self.anchor < self.head {
            self.anchor
        } else {
            self.head
        }
    }

    #[must_use]
    pub const fn end(&self) -> usize {
        if self.anchor < self.head {
            self.head
        } else {
            self.anchor
        }
    }

    #[must_use]
    pub const fn range(&self) -> Range<usize> {
        self.start()..self.end()
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    /// Whether the head is before the anchor.
    #[must_use]
    pub const fn is_reversed(&self) -> bool {
        self.head < self.anchor
    }
}

/// Sorts selections and merges any that overlap or touch at a cursor, so
/// every command sees a clean, ordered set. Never returns an empty set.
pub(crate) fn normalize(mut selections: Vec<Selection>) -> Vec<Selection> {
    selections.sort_by_key(|s| (s.start(), s.end()));
    let merged = selections
        .into_iter()
        .fold(Vec::<Selection>::new(), |mut out, s| {
            match out.last_mut() {
                Some(last)
                    if s.start() < last.end()
                        || (s.start() == last.end() && (s.is_empty() || last.is_empty())) =>
                {
                    let start = last.start();
                    let end = last.end().max(s.end());
                    *last = if last.is_reversed() {
                        Selection::new(end, start)
                    } else {
                        Selection::new(start, end)
                    };
                }
                _ => out.push(s),
            }
            out
        });
    if merged.is_empty() {
        vec![Selection::cursor(0)]
    } else {
        merged
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_selections_merge_and_keep_direction() {
        let merged = normalize(vec![
            Selection::new(10, 4),
            Selection::new(8, 12),
            Selection::cursor(20),
            Selection::cursor(20),
        ]);
        assert_eq!(merged, vec![Selection::new(12, 4), Selection::cursor(20)]);
        assert_eq!(normalize(Vec::new()), vec![Selection::cursor(0)]);
    }
}
