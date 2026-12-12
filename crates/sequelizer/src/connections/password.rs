//! Where a saved connection's password comes from, as the person picks
//! it on the form: the system's credential store (as before), asked each
//! time and never kept, libpq's own files and variables, or a command
//! such as `op read …`. Nothing but the choice (and the command) is saved.

use gpui::{App, Context, Div, Entity, ParentElement as _, Styled as _, div, px};
use sequelizer_store::{PasswordFrom, SavedConnection};

use super::{ConnectionForm, label, labeled, mono_field, note_text};
use crate::db::{LibpqFor, Password};
use crate::field::TextField;
use crate::theme::size::S2;
use crate::theme::{Appearance, Palette};
use crate::ui::segmented;

/// The choice, without the command's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Source {
    System,
    Ask,
    Libpq,
    Command,
}

/// The form's password choice and the command typed for it.
pub(super) struct PasswordSource {
    pub(super) source: Source,
    pub(super) command: Entity<TextField>,
}

impl PasswordSource {
    pub(super) fn new(
        saved: Option<&SavedConnection>,
        password: &Entity<TextField>,
        appearance: Appearance,
        cx: &mut Context<ConnectionForm>,
    ) -> Self {
        let (source, command) = match saved.map(|s| &s.password) {
            None | Some(PasswordFrom::System) => (Source::System, ""),
            Some(PasswordFrom::Ask) => (Source::Ask, ""),
            Some(PasswordFrom::Libpq) => (Source::Libpq, ""),
            Some(PasswordFrom::Command(command)) => (Source::Command, &**command),
        };
        password.update(cx, |field, _| {
            field.set_placeholder(hint(source, saved.is_some()));
        });
        Self {
            source,
            command: mono_field(command, "op read op://Team/orders/password", appearance, cx),
        }
    }

    /// What is saved, or why it can't be.
    pub(super) fn chosen(&self, cx: &App) -> Result<PasswordFrom, Box<str>> {
        Ok(match self.source {
            Source::System => PasswordFrom::System,
            Source::Ask => PasswordFrom::Ask,
            Source::Libpq => PasswordFrom::Libpq,
            Source::Command => {
                let command = self.command.read(cx).text().trim();
                if command.is_empty() {
                    return Err("Type the command that prints the password.".into());
                }
                PasswordFrom::Command(command.into())
            }
        })
    }

    /// Where Test finds the password when none is typed: as the window
    /// will, from the fields as they are now.
    pub(super) fn untyped(&self, stored: Option<Box<str>>, wanted: LibpqFor, cx: &App) -> Password {
        match self.source {
            Source::System => stored.map_or(Password::None, Password::Keychain),
            Source::Ask => Password::None,
            Source::Libpq => Password::Libpq(Box::new(wanted)),
            Source::Command => Password::Command(self.command.read(cx).text().trim().into()),
        }
    }
}

impl ConnectionForm {
    pub(super) fn password_picker(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let store = crate::secrets::STORE_NAME;
        let choices = [
            (Source::System, capitalised(store), None),
            (Source::Ask, "Ask each time".to_owned(), None),
            (Source::Libpq, ".pgpass and PGPASSWORD".to_owned(), None),
            (Source::Command, "A command".to_owned(), None),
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
            Source::Libpq => "Read when it opens, as psql would: PGPASSWORD, then ~/.pgpass (or PGPASSFILE), then a ~/.pg_service.conf entry for this server.".to_owned(),
            Source::Command => "Run in your login shell when it opens; its first line is the password. Nothing it prints is kept.".to_owned(),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(label(palette, "Password from"))
            .child(div().flex().child(picker))
            .children(
                (self.password_source.source == Source::Command)
                    .then(|| labeled(palette, "Command", &self.password_source.command)),
            )
            .child(note_text(palette, note))
    }
}

fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// What the password field says, empty, for each source.
fn hint(source: Source, editing: bool) -> String {
    match source {
        Source::System => kept_hint(editing),
        Source::Ask => "Only to test or connect now; never kept".to_owned(),
        Source::Libpq => "Leave empty: read from PGPASSWORD or .pgpass".to_owned(),
        Source::Command => "Leave empty: the command gives it".to_owned(),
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
