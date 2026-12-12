//! SQL shown outside the editor (an answer's query, a card's): coloured
//! as the editor colours it, a line at a time, each kept on its line.

use gpui::{Div, FontStyle, HighlightStyle, ParentElement, Styled, StyledText, div, rgb};
use sequelizer_sql::{Dialect, LineState, lex_line};

use crate::theme::Palette;
use crate::theme::ty::Type;

/// The first `most` lines of `sql`, coloured, each on one line: the
/// caller scrolls them sideways or cuts them.
pub fn lines(sql: &str, dialect: Dialect, most: usize, palette: &Palette) -> Vec<Div> {
    let mut state = LineState::Normal;
    sql.lines()
        .take(most)
        .map(|line| {
            let (spans, next) = lex_line(dialect, line, &state);
            state = next;
            let highlights: Vec<(std::ops::Range<usize>, HighlightStyle)> = spans
                .into_iter()
                .map(|(range, highlight)| {
                    let (colour, _, italic) = crate::editor::ink(&palette.code, highlight);
                    let style = HighlightStyle {
                        color: Some(rgb(colour).into()),
                        font_style: italic.then_some(FontStyle::Italic),
                        ..HighlightStyle::default()
                    };
                    (range, style)
                })
                .collect();
            // An empty line keeps its height. The text is the element's own.
            let text = if line.is_empty() {
                " ".to_owned()
            } else {
                line.to_owned()
            };
            div()
                .mono()
                .whitespace_nowrap()
                .text_color(rgb(palette.code.text))
                .child(StyledText::new(text).with_highlights(highlights))
        })
        .collect()
}
