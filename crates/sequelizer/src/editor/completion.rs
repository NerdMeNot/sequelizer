//! The completion menu: what `sequelizer_sql::complete` offers at the cursor.

use std::ops::Range;

use gpui::{
    AnyElement, IntoElement, ParentElement, Pixels, Point, Styled, anchored, deferred, div, px, rgb,
};
use sequelizer_context::Catalog;
use sequelizer_sql::{Completion, CompletionKind, Dialect};

use crate::theme::Code;

/// Items shown at most; the list is ranked, so the rest are rarely wanted.
const LIMIT: usize = 50;
/// Rows visible before the menu scrolls.
const ROWS: usize = 10;

#[derive(Debug)]
pub struct Menu {
    replace: Range<usize>,
    items: Vec<Completion>,
    selected: usize,
}

impl Menu {
    /// The menu at `offset`, if there is anything to offer. Without
    /// `open_anyway` it opens only once something has been typed.
    pub fn new(
        dialect: Dialect,
        text: &str,
        offset: usize,
        catalog: &Catalog,
        search_path: &[&str],
        open_anyway: bool,
    ) -> Option<Self> {
        let found = sequelizer_sql::complete(dialect, text, offset, catalog, search_path, LIMIT);
        let typed =
            !found.replace.is_empty() || text.get(..offset).is_some_and(|t| t.ends_with('.'));
        (!found.items.is_empty() && (typed || open_anyway)).then_some(Self {
            replace: found.replace,
            items: found.items,
            selected: 0,
        })
    }

    pub const fn replace_start(&self) -> usize {
        self.replace.start
    }

    /// Moves the highlight, wrapping at either end.
    pub fn step(&mut self, by: isize) {
        let n = self.items.len().max(1);
        let by = by.rem_euclid(isize::try_from(n).unwrap_or(1));
        self.selected = (self.selected + usize::try_from(by).unwrap_or(0)) % n;
    }

    /// The range to replace and the text to put there.
    pub fn chosen(&self) -> Option<(Range<usize>, &str)> {
        self.items
            .get(self.selected)
            .map(|item| (self.replace.clone(), &*item.insert))
    }

    pub fn render(&self, at: Point<Pixels>, code: &Code) -> AnyElement {
        let first = self.selected.saturating_sub(ROWS - 1);
        let rows = self
            .items
            .iter()
            .enumerate()
            .skip(first)
            .take(ROWS)
            .map(|(i, item)| {
                let background = if i == self.selected {
                    code.menu_selected
                } else {
                    code.menu
                };
                div()
                    .flex()
                    .gap_2()
                    .px_2()
                    .py(px(2.))
                    .bg(rgb(background))
                    .child(
                        div()
                            .w(px(14.))
                            .text_color(rgb(code.menu_detail))
                            .child(badge(item.kind)),
                    )
                    .child(
                        div()
                            .text_color(rgb(code.text))
                            .child(item.label.to_string()),
                    )
                    .child(div().flex_1())
                    .children(
                        item.detail
                            .as_ref()
                            .map(|d| div().text_color(rgb(code.menu_detail)).child(d.to_string())),
                    )
            });
        let list = div()
            .min_w(px(280.))
            .max_w(px(520.))
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(rgb(code.gutter))
            .bg(rgb(code.menu))
            .shadow_md()
            .font_family("Menlo")
            .text_size(px(12.))
            .children(rows);
        deferred(anchored().position(at).snap_to_window().child(list)).into_any_element()
    }
}

/// One letter for the kind of item, as the boards draw it.
const fn badge(kind: CompletionKind) -> &'static str {
    match kind {
        CompletionKind::Table => "T",
        CompletionKind::View => "V",
        CompletionKind::Column => "c",
        CompletionKind::Schema => "S",
        CompletionKind::Function => "ƒ",
        CompletionKind::Keyword => "k",
        CompletionKind::Join => "⋈",
        CompletionKind::Alias => "a",
        CompletionKind::Snippet => "…",
    }
}
