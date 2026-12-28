//! A bastion that is itself behind another: where the first one is. It is
//! signed in to with the same key, so nothing more is kept.

use gpui::{App, Context, Div, Entity, ParentElement as _, StatefulInteractiveElement as _};
use gpui::{InteractiveElement as _, Styled as _, div, px};
use sequelizer_engine::{Jump, Route};

use super::form::{Form, plain};
use super::form_view::{check_box, labeled, row};
use super::guess;
use crate::field::TextField;
use crate::theme::Palette;
use crate::theme::size::{S3, TIGHT};
use crate::theme::ty::Type as _;

pub(super) struct JumpFields {
    on: bool,
    host: Entity<TextField>,
    port: Entity<TextField>,
    user: Entity<TextField>,
}

impl JumpFields {
    pub(super) fn new(route: Option<&Route>, cx: &mut App) -> Self {
        let jump = route.and_then(|route| route.jump.as_ref());
        let port = jump.map_or_else(String::new, |jump| jump.port.to_string());
        Self {
            on: jump.is_some(),
            host: plain(jump.map_or("", |jump| &jump.host), "", cx),
            port: plain(&port, "22", cx),
            user: plain(jump.map_or("", |jump| &jump.user), "The same", cx),
        }
    }

    pub(super) fn fields(&self) -> [&Entity<TextField>; 3] {
        [&self.host, &self.port, &self.user]
    }

    /// Where the first bastion is, if there is one; `user`: who signs in
    /// to the second, and to both unless said.
    pub(super) fn typed(&self, user: &str, cx: &App) -> Result<Option<Jump>, Box<str>> {
        if !self.on {
            return Ok(None);
        }
        let host = self.host.read(cx).text().trim();
        if host.is_empty() {
            return Err("Fill in the first bastion’s host, or untick it.".into());
        }
        let own = self.user.read(cx).text().trim();
        Ok(Some(Jump {
            host: host.into(),
            port: guess::port(self.port.read(cx).text(), 22)?,
            user: if own.is_empty() { user } else { own }.into(),
        }))
    }
}

impl Form {
    /// Under the bastion's own fields, where a key signs in.
    pub(super) fn jump_part(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let jump = &self.jump;
        let through = div()
            .id("through-another")
            .debug_selector(|| "through-another".to_owned())
            .flex()
            .items_center()
            .gap(px(TIGHT))
            .small()
            .cursor_pointer()
            .child(check_box(jump.on, palette))
            .child("Reach it through another bastion, with the same key")
            .on_click(cx.listener(|form, _, _, cx| {
                form.jump.on = !form.jump.on;
                form.edited(cx);
            }));
        let fields = jump.on.then(|| {
            row([
                (
                    2.,
                    labeled(palette, "First bastion", None, &jump.host, false),
                ),
                (1., labeled(palette, "Port", None, &jump.port, false)),
                (1., labeled(palette, "SSH user", None, &jump.user, false)),
            ])
        });
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(div().flex().child(through))
            .children(fields)
    }

    /// `SEQUELIZER_DEV_SSH_JUMP=user@host:port`.
    pub(super) fn drive_jump(&mut self, cx: &mut Context<Self>) {
        let spec = crate::switches::var("SEQUELIZER_DEV_SSH_JUMP").unwrap_or_default();
        let Some(jump) = Jump::from_key(&spec) else {
            return;
        };
        self.jump.on = true;
        let port = jump.port.to_string();
        for (field, text) in self
            .jump
            .fields()
            .into_iter()
            .zip([&jump.host, &*port, &jump.user])
        {
            field.update(cx, |field, cx| field.set_text(text, cx));
        }
    }
}
