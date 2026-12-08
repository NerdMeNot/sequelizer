//! The completion menu: what `sequelizer_sql::complete` offers at the cursor.

use std::ops::Range;

use gpui::{
    AnyElement, IntoElement, ParentElement, Pixels, Point, Styled, anchored, deferred, div,
    prelude::FluentBuilder as _, px, rgb,
};
use sequelizer_context::Catalog;
use sequelizer_sql::{Completion, CompletionKind, Dialect};

use crate::theme::size::{RADIUS, RADIUS_SMALL, S1, S2, S4};
use crate::theme::ty::Type as _;
use crate::theme::{Code, Palette};
use crate::ui::popover_shadow;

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

    pub fn render(&self, at: Point<Pixels>, palette: &Palette) -> AnyElement {
        let code = &palette.code;
        let first = self.selected.saturating_sub(ROWS - 1);
        let rows = self
            .items
            .iter()
            .enumerate()
            .skip(first)
            .take(ROWS)
            .map(|(i, item)| {
                let chosen = i == self.selected;
                div()
                    .mx(px(S1))
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .px(px(6.))
                    .rounded(px(RADIUS_SMALL))
                    .when(chosen, |d| d.bg(rgb(code.menu_selected)))
                    .child(
                        div()
                            .size(px(16.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(3.))
                            .bg(rgb(kind_color(item.kind, code)))
                            .micro()
                            .semibold()
                            .text_color(rgb(palette.on_accent))
                            .child(badge(item.kind)),
                    )
                    .child(
                        div()
                            .mono()
                            .text_color(rgb(code.text))
                            .child(item.label.to_string()),
                    )
                    .child(div().flex_1().min_w(px(S4)))
                    .children(item.detail.as_ref().map(|d| {
                        div()
                            .caption()
                            .truncate()
                            .text_color(rgb(code.menu_detail))
                            .child(d.to_string())
                    }))
            });
        let list = div()
            .min_w(px(300.))
            .max_w(px(520.))
            .pt(px(S1))
            .rounded(px(RADIUS))
            .border_1()
            .border_color(rgb(palette.strong))
            .bg(rgb(code.menu))
            .shadow(popover_shadow(palette))
            .children(rows)
            .child(
                div()
                    .mt(px(S1))
                    .px(px(10.))
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .border_t_1()
                    .border_color(rgb(palette.line))
                    .caption()
                    .text_color(rgb(code.menu_detail))
                    .child("↵ or ⇥ inserts · esc closes"),
            );
        deferred(anchored().position(at).snap_to_window().child(list)).into_any_element()
    }
}

/// Each kind's colour, from the code palette, so a table reads as a table
/// at a glance and the menu matches the editor.
const fn kind_color(kind: CompletionKind, code: &Code) -> u32 {
    match kind {
        CompletionKind::Table | CompletionKind::Join => code.string,
        CompletionKind::View => code.type_name,
        CompletionKind::Column | CompletionKind::Alias => code.comment,
        CompletionKind::Schema | CompletionKind::Keyword => code.keyword,
        CompletionKind::Function => code.function,
        CompletionKind::Snippet => code.number,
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
