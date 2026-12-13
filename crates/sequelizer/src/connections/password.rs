//! Where a saved connection's password comes from, as the person picks
//! it on the form: kept by Sequelizer, or asked each time and never kept.
//! Nothing outside the app is read for it: no `.pgpass`, no environment
//! variables, no commands.

use gpui::{Context, Div, Entity, ParentElement as _, Styled as _, div, px};
use sequelizer_store::{PasswordFrom, SavedConnection};

use super::{ConnectionForm, label, note_text};
use crate::db::Password;
use crate::field::TextField;
use crate::theme::Palette;
use crate::theme::size::S2;
use crate::ui::segmented;

/// The choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Source {
    System,
    Ask,
}

/// The form's password choice.
pub(super) struct PasswordSource {
    pub(super) source: Source,
}

impl PasswordSource {
    pub(super) fn new(
        saved: Option<&SavedConnection>,
        password: &Entity<TextField>,
        cx: &mut Context<ConnectionForm>,
    ) -> Self {
        let source = match saved.map(|s| &s.password) {
            None | Some(PasswordFrom::System) => Source::System,
            Some(PasswordFrom::Ask) => Source::Ask,
        };
        password.update(cx, |field, _| {
            field.set_placeholder(hint(source, saved.is_some()));
        });
        Self { source }
    }

    /// What is saved.
    pub(super) const fn chosen(&self) -> PasswordFrom {
        match self.source {
            Source::System => PasswordFrom::System,
            Source::Ask => PasswordFrom::Ask,
        }
    }

    /// Where Test finds the password when none is typed: as the window
    /// will.
    pub(super) fn untyped(&self, stored: Option<Box<str>>) -> Password {
        match self.source {
            Source::System => stored.map_or(Password::None, Password::Keychain),
            Source::Ask => Password::None,
        }
    }
}

impl ConnectionForm {
    pub(super) fn password_picker(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let store = crate::secrets::STORE_NAME;
        let choices = [
            (Source::System, crate::secrets::CHOICE.to_owned(), None),
            (Source::Ask, "Ask each time".to_owned(), None),
        ];
        let picker = segmented(
            palette,
            "password-from",
            choices,
            self.password_source.source,
            cx,
            |form: &mut Self, source, _, cx| {
                form.password_source.source = source;
                let editing = form.editing.is_some();
                form.password.update(cx, |field, cx| {
                    field.set_placeholder(hint(source, editing));
                    cx.notify();
                });
                form.edited(cx);
                cx.notify();
            },
        );
        let note = match self.password_source.source {
            Source::System => format!(
                "Typed once, kept in {store} when the server accepts it; nowhere else."
            ),
            Source::Ask => "Typed each time the connection opens, and never kept. Type it above to connect now.".to_owned(),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(label(palette, "Password from"))
            .child(div().flex().child(picker))
            .child(note_text(palette, note))
    }
}

/// What the password field says, empty, for each source.
fn hint(source: Source, editing: bool) -> String {
    match source {
        Source::System => kept_hint(editing),
        Source::Ask => "Only to test or connect now; never kept".to_owned(),
    }
}

/// The field's hint when the system's store keeps the password.
pub(super) fn kept_hint(editing: bool) -> String {
    let store = crate::secrets::STORE_NAME;
    if editing {
        format!("Unchanged: kept in {store}")
    } else {
        format!("Kept in {store}")
    }
}
