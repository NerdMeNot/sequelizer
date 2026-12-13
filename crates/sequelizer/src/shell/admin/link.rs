//! Admin's own connection. It signs in as the window's login, the one the
//! connection was set up with (one login per connection: the person
//! decided, 2026-12-13), on a connection of its own so a stuck query never
//! holds up the screen meant to unstick it. What that login can't do is
//! said in place, with the grant that would give it.

use std::future::Future;

use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled, div, prelude::*, px, rgb};

use super::{AdminView, Link, Read};
use crate::db::{Connection, Credentials, Password, Spare, Target};
use crate::io::Io;
use crate::local::Local;
use crate::theme::Palette;
use crate::theme::size::{RADIUS_LARGE, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind};
use crate::windows;

/// Where Admin is, and the window's own way of signing in.
pub(in crate::shell) struct Place {
    /// The connection's name, as the window shows it.
    pub(in crate::shell) label: Box<str>,
    pub(in crate::shell) production: bool,
    /// The window's server and login, on the window's database.
    pub(in crate::shell) target: Target,
    pub(in crate::shell) own: Own,
    /// The server keeps reads by kind of process (`Capabilities::io_stats`).
    pub(in crate::shell) io_stats: bool,
}

/// The window's password, where Admin finds it again: for its own
/// connection, and for each job's. Cloned only to open another connection
/// as the same login.
#[derive(Clone)]
pub(in crate::shell) enum Own {
    /// The window's: asked of its open connection, which signed in with it,
    /// so the secrets aren't read again; `or` once that connection is gone.
    Like {
        spare: Spare,
        or: Box<Own>,
    },
    /// The saved connection's, kept by Sequelizer.
    Saved(i64),
    Keychain(Box<str>),
    /// Given for this run (development).
    Given(Box<str>),
    /// Typed when the window opened and not kept.
    Nothing,
}

impl Own {
    pub(in crate::shell) fn of(password: Password) -> Self {
        match password {
            Password::Given(password) | Password::Remember { password, .. } => {
                Self::Given(password)
            }
            Password::Keychain(account) => Self::Keychain(account),
            Password::Like(spare, _) => Self::Like {
                spare,
                or: Box::new(Self::Nothing),
            },
            Password::None | Password::Ask => Self::Nothing,
        }
    }

    fn credentials(&self) -> Option<Credentials> {
        match self {
            Self::Like { spare, or } => {
                if spare.alive() {
                    Some(Credentials::like(spare))
                } else {
                    or.credentials()
                }
            }
            Self::Saved(id) => Some(Credentials::saved(*id)),
            Self::Keychain(account) => Some(Credentials::password(Password::Keychain(
                // The account name goes to the IO thread with the request.
                Box::clone(account),
            ))),
            Self::Given(password) => Some(Credentials::password(Password::Given(
                // A password given for this run, signed in with again.
                Box::clone(password),
            ))),
            Self::Nothing => None,
        }
    }
}

impl AdminView {
    /// Reads this Mac's clock offset, then signs in as the window's login.
    pub(super) fn start(&mut self, cx: &Context<Self>) {
        let looking = cx.global::<Local>().ask(|store| store.local_offset().ok());
        let task = cx.spawn(async move |view, cx| {
            let offset = looking.await.flatten();
            view.update(cx, |view, cx| {
                view.offset = offset;
                view.sign_in(cx);
            })
            .ok();
        });
        self.link = Link::Opening { _task: task };
    }

    /// Opens another connection as the window's login, for a job that may
    /// run for hours while Admin goes on reading. What to open it with: the
    /// target (once its trusted hosts are read) and the login's secret.
    pub(super) fn like_admin(
        &self,
        cx: &Context<Self>,
    ) -> Option<(impl Future<Output = Target> + use<>, Credentials)> {
        // Like Admin's own connection, which signed in as this login: the
        // secrets aren't read again for each job.
        let credentials = match self.connection() {
            Some(connection) => Credentials::like(&connection.spare()),
            None => self.place.own.credentials()?,
        };
        // Copied: the target travels to the IO thread with the request.
        Some((
            windows::prepared(self.place.target.clone(), cx),
            credentials,
        ))
    }

    /// Opens Admin's connection as the window's login, or says why it
    /// can't: a window not saved has no password once its own connection
    /// has gone.
    fn sign_in(&mut self, cx: &mut Context<Self>) {
        let login = Box::clone(&self.place.target.user);
        let Some(credentials) = self.place.own.credentials() else {
            self.link = Link::Failed(
                format!(
                    "Admin signs in as {login}, as this window does. Its password wasn't kept \
                     and the window's connection has closed: reconnect the window, then try \
                     again."
                )
                .into(),
            );
            cx.notify();
            return;
        };
        // The window's target, copied for Admin's connection.
        let target = windows::prepared(self.place.target.clone(), cx);
        let task = cx.spawn(async move |view, cx| {
            let target = target.await;
            let opening = cx.update(|cx| Connection::open(cx.global::<Io>(), target, credentials));
            let opened = opening.await;
            view.update(cx, |view, cx| view.signed_in(opened, login, cx))
                .ok();
        });
        self.link = Link::Opening { _task: task };
        cx.notify();
    }

    fn signed_in(
        &mut self,
        opened: Result<Connection, sequelizer_pg::Error>,
        login: Box<str>,
        cx: &mut Context<Self>,
    ) {
        match opened {
            Ok(connection) => {
                self.link = Link::Open {
                    connection: Box::new(connection),
                    login,
                };
                self.access = None;
                self.read = Read::Nothing;
                self.said = None;
                self.read_access(cx);
                self.refresh(cx);
            }
            Err(error) => {
                self.link = Link::Failed(format!("Couldn't sign in as {login}: {error}").into());
            }
        }
        cx.notify();
    }

    /// Who Admin is signed in as, or, before it is, why not.
    pub(super) fn signed_in_card(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let Link::Open { login, .. } = &self.link else {
            return self.not_signed_in_card(palette, cx);
        };
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .p(px(S4))
            .rounded(px(RADIUS_LARGE))
            .bg(rgb(palette.work))
            .border_1()
            .border_color(rgb(palette.border))
            .child(
                div()
                    .body()
                    .child(div().semibold().child(format!("Signed in as {login}"))),
            )
            .child(
                div()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child("This connection's login: Work, Admin and the assistant all use it."),
            )
            .into_any_element()
    }

    /// In place of the page, before Admin has a connection.
    fn not_signed_in_card(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let Link::Failed(message) = &self.link else {
            return div().into_any_element();
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S2))
            .p(px(S4))
            .rounded(px(RADIUS_LARGE))
            .bg(rgb(palette.work))
            .border_1()
            .border_color(rgb(palette.border))
            .border_l_4()
            .border_color(rgb(palette.warning))
            .child(div().body().semibold().child("Admin couldn't connect"))
            .child(
                div()
                    .body()
                    .text_color(rgb(palette.muted))
                    .child(message.to_string()),
            )
            .child(
                div().flex().gap(px(S3)).pt(px(S1)).child(
                    Button::new("admin-try-again", "Try again")
                        .kind(Kind::Primary)
                        .small()
                        .render(palette)
                        .on_click(cx.listener(|view, _, _, cx| view.sign_in(cx))),
                ),
            )
            .into_any_element()
    }
}
