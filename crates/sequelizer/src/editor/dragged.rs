//! Text dragged into the editor from elsewhere (an explorer row): the
//! value the drop carries, and the chip that follows the pointer.

use gpui::{
    Context, IntoElement, ParentElement as _, Render, SharedString, Styled, Window, div, px, rgb,
};

use crate::theme::Appearance;
use crate::theme::size::{RADIUS_SMALL, S1, S2};
use crate::theme::ty::Type as _;
use crate::ui::popover_shadow;

/// What a drop into the editor types at the pointer.
#[derive(Clone)]
pub struct DraggedText {
    pub text: SharedString,
    pub appearance: Appearance,
}

impl Render for DraggedText {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        div()
            .px(px(S2))
            .py(px(S1))
            .rounded(px(RADIUS_SMALL))
            .border_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.work))
            .shadow(popover_shadow(palette))
            .mono()
            .small()
            .text_color(rgb(palette.work_text))
            .child(SharedString::clone(&self.text))
    }
}
