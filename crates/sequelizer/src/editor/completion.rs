//! The completion menu: what `sequelizer_sql::complete` offers at the cursor.

use std::ops::Range;

use gpui::{
    AnyElement, IntoElement, ParentElement, Pixels, Point, SharedString, Styled, anchored,
    deferred, div, prelude::FluentBuilder as _, px, rgb,
};
use sequelizer_context::{Catalog, Name};
use sequelizer_sql::{Completion, CompletionKind, Dialect};

use crate::assets::Icon;
use crate::theme::Palette;
use crate::theme::size::{ICON, LIST_ROW, RADIUS, RADIUS_SMALL, S1, S2, S4};
use crate::theme::ty::Type as _;
use crate::ui::{icon, popover_shadow};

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

    /// `means`: what a table is known to hold, said before its comment.
    pub fn render(
        &self,
        at: Point<Pixels>,
        means: impl Fn(&Name) -> Option<SharedString>,
        palette: &Palette,
    ) -> AnyElement {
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
                let known = item.table.as_ref().and_then(&means);
                // Elements own their text.
                let detail = known.or_else(|| item.detail.as_ref().map(|d| d.to_string().into()));
                div()
                    .h(px(LIST_ROW))
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .px(px(S2))
                    .rounded(px(RADIUS_SMALL))
                    .when(chosen, |d| d.bg(rgb(code.menu_selected)))
                    .child(icon(mark(item.kind), ICON, code.menu_detail))
                    .child(
                        div()
                            .flex_none()
                            .mono()
                            .text_color(rgb(code.text))
                            .child(item.label.to_string()),
                    )
                    .child(div().flex_1().min_w(px(S4)))
                    .children(detail.map(|detail| {
                        div()
                            .min_w_0()
                            .small()
                            .truncate()
                            .text_color(rgb(code.menu_detail))
                            .child(detail)
                    }))
            });
        let list = div()
            .min_w(px(320.))
            .max_w(px(520.))
            .p(px(S1))
            .rounded(px(RADIUS))
            .overflow_hidden()
            .border_1()
            .border_color(rgb(palette.border))
            .bg(rgb(code.menu))
            .shadow(popover_shadow(palette))
            .children(rows)
            .child(
                div()
                    .mt(px(S1))
                    .px(px(S2))
                    .h(px(LIST_ROW))
                    .flex()
                    .items_center()
                    .border_t_1()
                    .border_color(rgb(palette.line))
                    .small()
                    .text_color(rgb(code.menu_detail))
                    .child("⇥ to take it"),
            );
        deferred(anchored().position(at).snap_to_window().child(list)).into_any_element()
    }
}

/// The kind of item, by the icon it has elsewhere.
const fn mark(kind: CompletionKind) -> Icon {
    match kind {
        CompletionKind::Table => Icon::Table,
        CompletionKind::View => Icon::View,
        CompletionKind::Column => Icon::Letters,
        CompletionKind::Schema => Icon::Folder,
        CompletionKind::Function => Icon::Function,
        CompletionKind::Keyword => Icon::Code,
        CompletionKind::Join => Icon::Steps,
        CompletionKind::Alias => Icon::At,
        CompletionKind::Snippet => Icon::Bookmark,
    }
}
