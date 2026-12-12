//! Markdown as the app draws it: what the assistant writes, and what
//! people write about their tables. Headings, paragraphs, lists, quotes
//! and small tables, with **bold** and `code` marked; never images,
//! links or HTML (links are the app's own buttons, drawn elsewhere).

use std::ops::Range;

use gpui::{Div, HighlightStyle, ParentElement, Styled, StyledText, div, prelude::*, px, rgb};
use sequelizer_context::Block;

use crate::theme::Palette;
use crate::theme::size::{RADIUS, S1, S2};
use crate::theme::ty::Type;

/// `text` block by block, without its last `unsaid` blocks: set for
/// reading, a list's items kept close together and apart from the
/// paragraphs around them.
pub fn view(text: &str, unsaid: usize, palette: &Palette) -> Div {
    let blocks = sequelizer_context::blocks(text);
    let said = blocks.len().saturating_sub(unsaid);
    let mut out: Vec<Div> = Vec::new();
    let mut list: Vec<Div> = Vec::new();
    for block in blocks.iter().take(said) {
        if matches!(block, Block::Bullet(_) | Block::Numbered(..)) {
            list.push(block_view(block, palette));
            continue;
        }
        if !list.is_empty() {
            out.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .children(std::mem::take(&mut list)),
            );
        }
        out.push(block_view(block, palette));
    }
    if !list.is_empty() {
        out.push(div().flex().flex_col().gap(px(3.)).children(list));
    }
    div()
        .flex()
        .flex_col()
        .gap(px(S2 + 2.))
        .prose()
        .children(out)
}

/// One block, as [`view`] draws it.
pub fn block_view(block: &Block<'_>, palette: &Palette) -> Div {
    match block {
        Block::Heading(words) => div().mt(px(2.)).title().child(prose(words, palette)),
        Block::Paragraph(lines) => div().child(prose(&lines.join(" "), palette)),
        Block::Bullet(item) => list_item("•".to_owned(), item, palette),
        Block::Numbered(number, item) => list_item(format!("{number}."), item, palette),
        Block::Quote(words) => div()
            .pl(px(S2 + 2.))
            .border_l_2()
            .border_color(rgb(palette.border))
            .text_color(rgb(palette.muted))
            .child(prose(words, palette)),
        Block::Table(rows) => table_view(rows, palette),
    }
}

/// One list item: its marker in a narrow column, the item beside it,
/// wrapping under itself.
fn list_item(marker: String, item: &str, palette: &Palette) -> Div {
    div()
        .flex()
        .gap(px(S1 + 2.))
        .child(
            div()
                .flex_none()
                .min_w(px(14.))
                .text_color(rgb(palette.muted))
                .tabular()
                .child(marker),
        )
        .child(div().flex_1().min_w_0().child(prose(item, palette)))
}

/// A small table in an answer: a quiet head, columns sharing the width,
/// columns of figures on the right in figures of one width.
fn table_view(rows: &[Vec<&str>], palette: &Palette) -> Div {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let figures: Vec<bool> = (0..columns)
        .map(|column| {
            let mut cells = rows
                .iter()
                .skip(1)
                .filter_map(|row| row.get(column))
                .peekable();
            cells.peek().is_some()
                && cells.all(|cell| {
                    let cell = cell
                        .trim()
                        .trim_start_matches(['$', '€', '£'])
                        .replace(',', "");
                    cell.trim_end_matches('%').parse::<f64>().is_ok()
                })
        })
        .collect();
    div()
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(palette.border))
        .overflow_hidden()
        .small()
        .children(rows.iter().enumerate().map(|(at, row)| {
            div()
                .flex()
                .when(at > 0, |d| d.border_t_1().border_color(rgb(palette.line)))
                .when(at == 0, |d| {
                    d.medium()
                        .text_color(rgb(palette.muted))
                        .bg(rgb(palette.stripe))
                })
                .children((0..columns).map(|column| {
                    let right = figures.get(column).copied().unwrap_or(false);
                    div()
                        .flex_1()
                        .min_w_0()
                        .px(px(S2))
                        .py(px(4.))
                        .when(right, |d| d.text_right().tabular())
                        .child(prose(row.get(column).copied().unwrap_or_default(), palette))
                }))
        }))
}

/// Words with markdown's marks taken out: **bold** drawn semibold, and
/// what was in backticks (a table, a column) set off as code.
pub fn prose(text: &str, palette: &Palette) -> StyledText {
    let (plain, code, bold) = marked(text);
    // Set off by a quiet ground, in the text's own colour: not a link.
    let code_style = HighlightStyle {
        background_color: Some(rgb(palette.chip).into()),
        ..HighlightStyle::default()
    };
    let bold_style = HighlightStyle {
        font_weight: Some(crate::theme::ty::SEMIBOLD),
        ..HighlightStyle::default()
    };
    // Highlights go in order of where they start, as StyledText wants.
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = code
        .into_iter()
        .map(|range| (range, code_style))
        .chain(bold.into_iter().map(|range| (range, bold_style)))
        .collect();
    highlights.sort_by_key(|(range, _)| range.start);
    StyledText::new(plain).with_highlights(highlights)
}

/// `text` without its marks, the byte ranges of the result that were
/// `code`, and those that were **bold**. A mark left open is kept as
/// written; `**` inside code is code.
pub fn marked(text: &str) -> (String, Vec<Range<usize>>, Vec<Range<usize>>) {
    let mut plain = String::with_capacity(text.len());
    let (mut code, mut bold) = (Vec::new(), Vec::new());
    // Where an open mark starts: in `plain`, and in `text`.
    let mut code_at: Option<(usize, usize)> = None;
    let mut bold_at: Option<(usize, usize)> = None;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c == '`' {
            match code_at.take() {
                Some((start, _)) => code.push(start..plain.len()),
                None => code_at = Some((plain.len(), text.len() - rest.len())),
            }
            rest = rest.get(1..).unwrap_or_default();
        } else if code_at.is_none() && rest.starts_with("**") {
            match bold_at.take() {
                Some((start, _)) => bold.push(start..plain.len()),
                None => bold_at = Some((plain.len(), text.len() - rest.len())),
            }
            rest = rest.get(2..).unwrap_or_default();
        } else {
            plain.push(c);
            rest = rest.get(c.len_utf8()..).unwrap_or_default();
        }
    }
    // A mark left open: the text from it on is put back as written.
    let open = [code_at, bold_at]
        .into_iter()
        .flatten()
        .min_by_key(|(at, _)| *at);
    if let Some((at, from)) = open {
        plain.truncate(at);
        plain.push_str(text.get(from..).unwrap_or_default());
        code.retain(|range| range.end <= at);
        bold.retain(|range| range.end <= at);
    }
    (plain, code, bold)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backticks_become_code() {
        let (plain, code, bold) = marked("read of `public.orders`, by **status**");
        assert_eq!(plain, "read of public.orders, by status");
        assert_eq!(code, vec![Range { start: 8, end: 21 }]);
        assert_eq!(bold, vec![Range { start: 26, end: 32 }]);
        // An unclosed one is left as written.
        assert_eq!(marked("a `b").0, "a `b");
        assert_eq!(marked("a `b").1, Vec::<Range<usize>>::new());
        assert_eq!(marked("a **b").0, "a **b");
        // `**` inside code is code.
        let (plain, code, bold) = marked("`a**b` and é**x**");
        assert_eq!(plain, "a**b and éx");
        assert_eq!(code, vec![Range { start: 0, end: 4 }]);
        assert_eq!(bold, vec![Range { start: 11, end: 12 }]);
    }
}
