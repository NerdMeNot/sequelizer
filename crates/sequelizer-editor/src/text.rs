//! Where the cursor may stop: characters as people see them, words, and
//! display columns.
//!
//! Character steps keep combining marks, variation selectors, emoji
//! modifiers, zero-width-joiner sequences and flag pairs together, so the
//! cursor never lands inside "é" or a family emoji. This covers what SQL
//! text holds in practice; it is not the full Unicode segmentation
//! algorithm.

/// Characters that join the one before them.
fn extends(c: char) -> bool {
    matches!(u32::from(c),
        0x0300..=0x036F | 0x0483..=0x0489 | 0x0591..=0x05BD | 0x0610..=0x061A
        | 0x064B..=0x065F | 0x0E31 | 0x0E34..=0x0E3A | 0x0E47..=0x0E4E
        | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x200C | 0x20D0..=0x20FF
        | 0xFE00..=0xFE0F | 0xFE20..=0xFE2F | 0x1F3FB..=0x1F3FF
        | 0xE0020..=0xE007F | 0xE0100..=0xE01EF)
}

fn regional_indicator(c: char) -> bool {
    matches!(u32::from(c), 0x1F1E6..=0x1F1FF)
}

const ZWJ: char = '\u{200D}';

/// The end of the character as seen, starting at `offset`.
#[must_use]
pub fn next_boundary(text: &str, offset: usize) -> usize {
    let Some(rest) = text.get(offset..) else {
        return text.len();
    };
    let mut chars = rest.char_indices().peekable();
    let Some((_, first)) = chars.next() else {
        return text.len();
    };
    let mut end = offset + first.len_utf8();
    let mut pending_pair = regional_indicator(first);
    while let Some(&(i, c)) = chars.peek() {
        if extends(c) {
            end = offset + i + c.len_utf8();
            chars.next();
        } else if c == ZWJ {
            chars.next();
            end = offset + i + c.len_utf8();
            if let Some((j, joined)) = chars.next() {
                end = offset + j + joined.len_utf8();
            }
        } else if pending_pair && regional_indicator(c) {
            pending_pair = false;
            end = offset + i + c.len_utf8();
            chars.next();
        } else {
            break;
        }
    }
    end
}

/// The start of the character as seen, ending at `offset`.
#[must_use]
pub fn previous_boundary(text: &str, offset: usize) -> usize {
    let Some(head) = text.get(..offset) else {
        return 0;
    };
    // Walk forward from the line's start: lines are short, and this reuses
    // the forward rules exactly.
    let line_start = head.rfind('\n').map_or(0, |i| i + 1);
    if line_start == offset {
        return head.char_indices().next_back().map_or(0, |(i, _)| i);
    }
    let mut at = line_start;
    loop {
        let next = next_boundary(text, at);
        if next >= offset {
            return at;
        }
        at = next;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Word,
    Space,
    Newline,
    Punct,
}

fn class(c: char) -> Class {
    match c {
        '\n' => Class::Newline,
        c if c.is_whitespace() => Class::Space,
        // `$` belongs to PostgreSQL identifiers and parameters.
        c if c.is_alphanumeric() || c == '_' || c == '$' => Class::Word,
        _ => Class::Punct,
    }
}

/// Whether `c` is part of a word.
#[must_use]
pub fn is_word(c: char) -> bool {
    class(c) == Class::Word
}

/// Option-right: past any spaces, then to the end of the word or the run
/// of punctuation. Stops at a line end.
#[must_use]
pub fn word_end(text: &str, offset: usize) -> usize {
    let rest = text.get(offset..).unwrap_or("");
    let mut chars = rest
        .char_indices()
        .skip_while(|&(_, c)| class(c) == Class::Space)
        .peekable();
    let Some(&(_, first)) = chars.peek() else {
        return text.len();
    };
    if class(first) == Class::Newline {
        return chars
            .peek()
            .map_or(text.len(), |&(i, c)| offset + i + c.len_utf8());
    }
    let kind = class(first);
    chars
        .find(|&(_, c)| class(c) != kind)
        .map_or(text.len(), |(i, _)| offset + i)
}

/// Option-left: back over spaces, then to the start of the word or the run
/// of punctuation. Stops at a line start.
#[must_use]
pub fn word_start(text: &str, offset: usize) -> usize {
    let head = text.get(..offset).unwrap_or("");
    let mut chars = head
        .char_indices()
        .rev()
        .skip_while(|&(_, c)| class(c) == Class::Space)
        .peekable();
    let Some(&(i, first)) = chars.peek() else {
        return 0;
    };
    if class(first) == Class::Newline {
        return i;
    }
    let kind = class(first);
    let mut start = i;
    for (j, c) in chars {
        if class(c) != kind {
            break;
        }
        start = j;
    }
    start
}

/// The word around `offset`, for double-click and cmd-d. Empty when
/// `offset` touches no word.
#[must_use]
pub fn word_at(text: &str, offset: usize) -> std::ops::Range<usize> {
    let head = text.get(..offset).unwrap_or("");
    let tail = text.get(offset..).unwrap_or("");
    let start = head
        .char_indices()
        .rev()
        .take_while(|&(_, c)| is_word(c))
        .last()
        .map_or(offset, |(i, _)| i);
    let end = tail
        .char_indices()
        .find(|&(_, c)| !is_word(c))
        .map_or(text.len(), |(i, _)| offset + i);
    start..end
}

/// The display column of byte `column` in `line`: tabs go to the next
/// multiple of `tab_size`, everything else is one column.
#[must_use]
pub fn display_column(line: &str, column: usize, tab_size: usize) -> usize {
    line.get(..column)
        .unwrap_or(line)
        .chars()
        .fold(0, |col, c| {
            if c == '\t' {
                (col / tab_size + 1) * tab_size
            } else if extends(c) || c == ZWJ {
                col
            } else {
                col + 1
            }
        })
}

/// The byte column in `line` closest to display column `target`.
#[must_use]
pub fn column_for_display(line: &str, target: usize, tab_size: usize) -> usize {
    let mut col = 0;
    for (i, c) in line.char_indices() {
        if col >= target {
            return i;
        }
        col = if c == '\t' {
            (col / tab_size + 1) * tab_size
        } else if extends(c) || c == ZWJ {
            col
        } else {
            col + 1
        };
    }
    line.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_keep_what_people_see_as_one_character_together() {
        let s = "e\u{301}x"; // é as e + combining acute
        assert_eq!(next_boundary(s, 0), 3);
        assert_eq!(previous_boundary(s, 3), 0);
        let family = "a👨\u{200D}👩\u{200D}👧b";
        let after_a = 1;
        let end = next_boundary(family, after_a);
        assert_eq!(family.get(end..), Some("b"));
        assert_eq!(previous_boundary(family, end), after_a);
        let flags = "🇫🇷🇩🇪";
        assert_eq!(next_boundary(flags, 0), 8);
        assert_eq!(next_boundary(flags, 8), 16);
        let thumbs = "👍🏽!";
        assert_eq!(next_boundary(thumbs, 0), 8);
    }

    #[test]
    fn words_follow_sql_identifiers() {
        let s = "select o.customer_id, $1 from";
        assert_eq!(word_end(s, 0), 6);
        assert_eq!(word_end(s, 6), 8);
        assert_eq!(word_end(s, 8), 9);
        assert_eq!(word_end(s, 9), 20);
        assert_eq!(word_start(s, 20), 9);
        assert_eq!(word_at(s, 12), 9..20);
        assert_eq!(word_at(s, 23), 22..24);
    }

    #[test]
    fn tabs_take_display_columns() {
        assert_eq!(display_column("\tab", 1, 4), 4);
        assert_eq!(display_column("a\tb", 2, 4), 4);
        assert_eq!(column_for_display("\tab", 5, 4), 2);
        assert_eq!(column_for_display("ab", 9, 4), 2);
    }
}
