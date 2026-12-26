//! What the form asks for a database at an address of its own, signed in
//! to with a token (Turso): the address and the token, and nothing else.

use gpui::{App, Context, Div, ParentElement as _, Styled as _, prelude::*, px, rgb};
use sequelizer_engine::Engine;
use sequelizer_turso::Address;

use super::form::Form;
use super::form_view::{label, labeled, note};
use super::guess::on_this_mac;
use crate::theme::Palette;
use crate::theme::size::S3;
use crate::theme::ty::Type as _;

/// What an address looks like, in the empty field.
pub(super) const HINT: &str = "libsql://shop-acme.turso.io";

/// As long as any token: one being typed by hand isn't taken letter by
/// letter.
const TOKEN: usize = 32;

/// The engine and the address `text` names, where it says so itself.
pub(super) fn token_address(text: &str) -> Option<(Engine, &str)> {
    let address = Address::read(text).ok()?;
    let is_theirs = |ending| address.host.ends_with(ending);
    let is_named = ["libsql://", "turso://"].iter().any(|start| {
        text.get(..start.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(start))
    });
    let has_token = text.contains("://") && address.token.is_some();
    (is_named || has_token || is_theirs(".turso.io")).then_some((Engine::Turso, text))
}

impl Form {
    /// The address typed, as it is kept: never with a token in it.
    pub(super) fn address_typed(&self, cx: &App) -> Result<Box<str>, Box<str>> {
        let text = self.file.text(cx);
        if text.is_empty() {
            return Err("Fill in the database’s URL.".into());
        }
        let address = Address::read(text)
            .map_err(|_| format!("That isn’t a database’s URL. Turso’s look like {HINT}."))?;
        Ok(address.shown().into())
    }

    /// A token pasted in the address, moved to its own field.
    pub(super) fn take_token(&self, cx: &mut Context<Self>) {
        if !self.engine.takes_token() {
            return;
        }
        let Ok(address) = Address::read(self.file.text(cx)) else {
            return;
        };
        let Some(token) = address.token.as_deref().filter(|t| t.len() >= TOKEN) else {
            return;
        };
        self.password
            .update(cx, |field, cx| field.set_text(token, cx));
        self.file
            .path
            .update(cx, |field, cx| field.set_text(&address.shown(), cx));
    }

    /// The address, and the token beside whether it is kept.
    pub(super) fn token_part(&self, body: Div, palette: &Palette, cx: &Context<Self>) -> Div {
        let plain = Address::read(self.file.text(cx))
            .is_ok_and(|at| at.is_plain() && !on_this_mac(at.host_alone()));
        body.child(labeled(
            palette,
            "Database URL",
            None,
            &self.file.path,
            false,
        ))
        .when(plain, |d| {
            d.child(gpui::div().small().text_color(rgb(palette.danger)).child(
                "This address isn’t encrypted: the token, and all that is read, can be seen on the way.",
            ))
        })
        .child(self.password_row(palette, cx))
        .child(note(
            palette,
            "Both are on the database’s page at turso.tech. A read-only token is enough to look around; a server of your own may need none.",
        ))
        .gap(px(S3))
    }
}

/// What an engine's secret is called, where people read it.
pub(super) const fn secret_name(engine: Engine) -> &'static str {
    if engine.takes_token() {
        "Auth token"
    } else {
        "Password"
    }
}

/// The label over a secret of `engine`'s.
pub(super) fn secret_label(engine: Engine, palette: &Palette) -> Div {
    label(palette, secret_name(engine), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_of_tursos_is_known_wherever_it_is_typed() {
        for text in [
            "libsql://shop-acme.turso.io",
            "Turso://shop",
            "https://shop-acme.turso.io",
            "shop-acme.aws-us-east-1.turso.io",
            "http://127.0.0.1:8080?authToken=ey.x",
        ] {
            assert_eq!(token_address(text), Some((Engine::Turso, text)));
        }
        for text in [
            "postgres://a@b/shop",
            "https://files.example.com/shop.duckdb",
            "libsql://",
            "orders.internal",
            "postgres://a@b/shop?application_name=x",
            "host=x dbname=a",
            "",
        ] {
            assert_eq!(token_address(text), None, "{text}");
        }
    }
}
