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

/// The readings an answer that asks offers, for the person to pick one:
/// the list ending an answer that has no SQL, after words that ask
/// something. At most six; none when the answer doesn't ask.
#[must_use]
pub fn choices(answer: &str) -> Vec<&str> {
    const MOST: usize = 6;
    let parts = crate::parts(answer);
    if parts
        .iter()
        .any(|part| !matches!(part, crate::Part::Text(_)))
    {
        return Vec::new();
    }
    let Some(crate::Part::Text(last)) = parts.last() else {
        return Vec::new();
    };
    let blocks = blocks(last);
    let items: Vec<&str> = blocks
        .iter()
        .rev()
        .map_while(|block| match block {
            Block::Bullet(item) | Block::Numbered(_, item) => Some(*item),
            _ => None,
        })
        .collect();
    let asks = blocks
        .iter()
        .rev()
        .nth(items.len())
        .is_some_and(|block| match block {
            // "Do you want it by:" then "- Day?": the items ask.
            Block::Paragraph(lines) => {
                lines.iter().any(|line| line.contains('?'))
                    || lines.last().is_some_and(|line| line.ends_with(':'))
                        && items.iter().all(|item| item.ends_with('?'))
            }
            Block::Heading(words) | Block::Quote(words) => words.contains('?'),
            _ => false,
        });
    if !asks || items.len() < 2 || items.len() > MOST {
        return Vec::new();
    }
    items.into_iter().rev().collect()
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
    fn an_answer_that_asks_offers_its_readings() {
        let asks = "Which do you mean?\n\n- Orders placed this month\n- Orders shipped this month";
        assert_eq!(
            choices(asks),
            ["Orders placed this month", "Orders shipped this month"]
        );
        let numbered = "Do you want revenue by:\n1. Day?\n2. Week?\n3. Month?";
        assert_eq!(choices(numbered), ["Day?", "Week?", "Month?"]);
        // A list that doesn't follow a question, or comes with SQL, isn't one.
        assert_eq!(choices("Statuses:\n- paid\n- shipped"), Vec::<&str>::new());
        assert_eq!(
            choices("Which?\n- a\n- b\n\n```sql\nSELECT 1\n```"),
            Vec::<&str>::new()
        );
        // One item is no choice.
        assert_eq!(choices("Which?\n- a"), Vec::<&str>::new());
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
