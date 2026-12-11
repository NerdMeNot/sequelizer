//! An answer's words as blocks, the way the panel draws them: headings,
//! list items, quotes, tables and paragraphs, from the markdown models
//! write. Inline marks (bold, `code`) are left in the text for the view.

/// One block of an answer's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block<'a> {
    /// `# Heading`, at any level: the panel has one heading size.
    Heading(&'a str),
    /// `- item`, `* item` or `+ item`, nested or not.
    Bullet(&'a str),
    /// `1. item`: its number as written, and the item.
    Numbered(&'a str, &'a str),
    /// `> quoted`.
    Quote(&'a str),
    /// `| a | b |` rows, the first the header; the `|---|` rule dropped.
    Table(Vec<Vec<&'a str>>),
    /// Lines of one paragraph, to be joined by spaces.
    Paragraph(Vec<&'a str>),
}

/// `text` as blocks. Blank lines end paragraphs; a horizontal rule
/// (`---`) is dropped.
#[must_use]
pub fn blocks(text: &str) -> Vec<Block<'_>> {
    let mut blocks = Vec::new();
    let mut lines = text.lines().map(str::trim_end).peekable();
    while let Some(line) = lines.next() {
        let bare = line.trim_start();
        if bare.is_empty() || is_rule(bare) {
            continue;
        }
        if bare.starts_with('|') {
            let mut rows = vec![cells(bare)];
            while let Some(next) = lines.next_if(|next| next.trim_start().starts_with('|')) {
                let next = next.trim_start();
                if !is_table_rule(next) {
                    rows.push(cells(next));
                }
            }
            blocks.push(Block::Table(rows));
            continue;
        }
        if let Some(block) = single(bare) {
            blocks.push(block);
            continue;
        }
        let mut paragraph = vec![bare];
        while let Some(next) = lines.next_if(|next| {
            let next = next.trim_start();
            !next.is_empty() && !next.starts_with('|') && !is_rule(next) && single(next).is_none()
        }) {
            paragraph.push(next.trim_start());
        }
        blocks.push(Block::Paragraph(paragraph));
    }
    blocks
}

/// A block that is one line: a heading, a list item or a quote.
fn single(line: &str) -> Option<Block<'_>> {
    if line.starts_with('#') {
        let words = line.trim_start_matches('#');
        // `#tag` without a space is words, not a heading.
        if words.starts_with(' ') {
            return Some(Block::Heading(words.trim()));
        }
    }
    for marker in ["- ", "* ", "+ "] {
        if let Some(item) = line.strip_prefix(marker) {
            return Some(Block::Bullet(item.trim()));
        }
    }
    if let Some(quoted) = line.strip_prefix('>') {
        return Some(Block::Quote(quoted.trim()));
    }
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 && digits <= 3 {
        let (number, rest) = line.split_at(digits);
        if let Some(item) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return Some(Block::Numbered(number, item.trim()));
        }
    }
    None
}

fn is_rule(line: &str) -> bool {
    line.len() >= 3 && (line.chars().all(|c| c == '-') || line.chars().all(|c| c == '*'))
}

/// `|---|:--:|`: the line under a table's header.
fn is_table_rule(line: &str) -> bool {
    line.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

fn cells(line: &str) -> Vec<&str> {
    let inner = line.trim().trim_start_matches('|').trim_end_matches('|');
    inner.split('|').map(str::trim).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_becomes_blocks() {
        let text = "## Orders by status\n\nMost are **delivered**;\nthe rest wait.\n\n- `paid`: 12\n  * nested\n1. First\n2) Second\n> A note\n---\n| status | n |\n|---|--:|\n| paid | 12 |\n#hashtag stays words";
        assert_eq!(
            blocks(text),
            [
                Block::Heading("Orders by status"),
                Block::Paragraph(vec!["Most are **delivered**;", "the rest wait."]),
                Block::Bullet("`paid`: 12"),
                Block::Bullet("nested"),
                Block::Numbered("1", "First"),
                Block::Numbered("2", "Second"),
                Block::Quote("A note"),
                Block::Table(vec![vec!["status", "n"], vec!["paid", "12"]]),
                Block::Paragraph(vec!["#hashtag stays words"]),
            ]
        );
    }

    #[test]
    fn plain_words_are_one_paragraph() {
        assert_eq!(
            blocks("Just words."),
            [Block::Paragraph(vec!["Just words."])]
        );
        assert_eq!(blocks("\n\n"), Vec::<Block<'_>>::new());
        // A year at the start of a line isn't a list.
        assert_eq!(
            blocks("2024. A year"),
            [Block::Paragraph(vec!["2024. A year"])]
        );
    }
}
