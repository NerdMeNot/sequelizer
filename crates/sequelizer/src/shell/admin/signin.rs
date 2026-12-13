//! Which login Admin signs in as. By default it is the window's own; the
//! person may choose another for Admin alone (a DBA's login, with Work's
//! tabs staying on a read-only one): a login saved for the same server as
//! another connection, or one typed here, its password kept in the
//! Keychain only if they ask. A window opened without being saved has no
//! password to sign Admin in with, so Admin asks for one.

use std::future::Future;

use gpui::{
    AnyElement, Context, Div, Entity, FocusHandle, Focusable as _, IntoElement, ParentElement,
    SharedString, Styled, Subscription, Window, div, prelude::*, px, rgb, rgba,
};
use sequelizer_store::SavedConnection;

use super::{AdminView, Link, Read, Step, as_login};
use crate::db::{
    Connection, Credentials, Password, Spare, Target, admin_login_account_for, forget_secret,
};
use crate::field::{FieldEvent, TextField};
use crate::io::Io;
use crate::local::Local;
use crate::theme::Palette;
use crate::theme::size::{RADIUS_LARGE, S1, S2, S3, S4, S6};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, popover_shadow, segmented};
use crate::windows;

/// Where Admin is, and the window's own way of signing in.
pub(in crate::shell) struct Place {
    /// The connection's name, as the window shows it.
    pub(in crate::shell) label: Box<str>,
    pub(in crate::shell) production: bool,
    /// The window's server and login, on the window's database.
    pub(in crate::shell) target: Target,
    /// The saved connection the window is, if it is one.
    pub(in crate::shell) saved: Option<i64>,
    pub(in crate::shell) own: Own,
    /// The server keeps reads by kind of process (`Capabilities::io_stats`).
    pub(in crate::shell) io_stats: bool,
}

/// A login's password, where Admin finds it again: for its own
/// connection, and for each job's. Cloned only to open another connection
/// as the same login.
#[derive(Clone)]
pub(in crate::shell) enum Own {
    /// The window's: asked of its open connection, which signed in with it,
    /// so the Keychain isn't read again; `or` once that connection is gone.
    Like {
        spare: Spare,
        or: Box<Own>,
    },
    /// The saved connection's, in the Keychain.
    Saved(i64),
    Keychain(Box<str>),
    /// Given for this run (development).
    Given(Box<str>),
    /// Found again where the saved connection says: libpq's files or a
    /// command.
    Libpq(Box<crate::db::LibpqFor>),
    Command(Box<str>),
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
            Password::Libpq(wanted) => Self::Libpq(wanted),
            Password::Command(command) => Self::Command(command),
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
            // Read again where it was found, for each connection.
            Self::Libpq(wanted) => Some(Credentials::password(Password::Libpq(Box::clone(wanted)))),
            Self::Command(command) => Some(Credentials::password(Password::Command(Box::clone(
                command,
            )))),
            Self::Nothing => None,
        }
    }
}

/// How Admin signed in: enough to open another connection as the same
/// login.
pub(super) struct Way {
    target: Target,
    secret: Own,
}

/// Another saved connection to the same server, with a login of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Sibling {
    pub(super) id: i64,
    pub(super) name: Box<str>,
    pub(super) user: Box<str>,
    target: Target,
}

/// What the store says about Admin on this connection.
struct Looked {
    chosen: Option<Box<str>>,
    siblings: Vec<Sibling>,
    offset: Option<i64>,
}

/// The sheet where the person gives Admin a login.
pub(super) struct SignIn {
    login: Entity<TextField>,
    password: Entity<TextField>,
    /// Keep the password in the Keychain for next time (saved
    /// connections only).
    keep: bool,
    focus: FocusHandle,
    state: Step,
    _events: [Subscription; 2],
}

impl SignIn {
    /// Types `login` and `password` in, as the person would.
    pub(super) fn type_in(&self, login: &str, password: &str, cx: &mut gpui::App) {
        self.login.update(cx, |field, cx| field.set_text(login, cx));
        self.password
            .update(cx, |field, cx| field.set_text(password, cx));
    }
}

impl AdminView {
    /// Looks up the login chosen for Admin and the other logins saved for
    /// this server, then signs in.
    pub(super) fn start(&mut self, cx: &Context<Self>) {
        let saved = self.place.saved;
        let (host, port, user) = (
            // Copied for the store's thread.
            self.place.target.host.clone(),
            self.place.target.port,
            self.place.target.user.clone(),
        );
        let looking = cx.global::<Local>().ask(move |store| Looked {
            chosen: saved.and_then(|id| store.admin_login(id).ok().flatten()),
            siblings: store.connections().map_or_else(
                |_| Vec::new(),
                |all| siblings(&all, saved, &host, port, &user),
            ),
            offset: store.local_offset().ok(),
        });
        let task = cx.spawn(async move |view, cx| {
            let looked = looking.await;
            view.update(cx, |view, cx| view.looked(looked, cx)).ok();
        });
        self.link = Link::Opening { _task: task };
    }

    fn looked(&mut self, looked: Option<Looked>, cx: &mut Context<Self>) {
        let Looked {
            chosen,
            siblings,
            offset,
        } = looked.unwrap_or(Looked {
            chosen: None,
            siblings: Vec::new(),
            offset: None,
        });
        self.siblings = siblings;
        self.offset = offset;
        let sibling = chosen
            .as_deref()
            .and_then(|login| self.siblings.iter().find(|s| *s.user == *login));
        match (chosen.as_deref(), sibling, self.place.saved) {
            (Some(_), Some(sibling), _) => {
                let (target, id) = (self.on_database(&sibling.target), sibling.id);
                self.sign_in_as(target, Own::Saved(id), false, None, cx);
            }
            (Some(login), None, Some(id)) => {
                let target = as_login(&self.place.target, login);
                let secret = Own::Keychain(admin_login_account_for(id));
                self.sign_in_as(target, secret, false, None, cx);
            }
            _ => self.sign_in_own(cx),
        }
    }

    /// `target`, on the window's database.
    fn on_database(&self, target: &Target) -> Target {
        Target {
            database: Box::clone(&self.place.target.database),
            // The sibling's server and login, copied for this connection.
            ..target.clone()
        }
    }

    /// Signs Admin in as the window's own login, or asks for a password
    /// when the window has none to give.
    fn sign_in_own(&mut self, cx: &mut Context<Self>) {
        if self.place.own.credentials().is_none() {
            self.link = Link::SignIn;
            cx.notify();
        } else {
            // The window's target and secret, copied for Admin's connection.
            let (target, secret) = (self.place.target.clone(), self.place.own.clone());
            self.sign_in_as(target, secret, true, None, cx);
        }
    }

    /// Opens another connection as the login Admin is signed in as, for a
    /// job that may run for hours while Admin goes on reading.
    /// What to open it with: the target (once its trusted hosts are read)
    /// and the login's secret.
    pub(super) fn like_admin(
        &self,
        cx: &Context<Self>,
    ) -> Option<(impl Future<Output = Target> + use<>, Credentials)> {
        let Link::Open { way, .. } = &self.link else {
            return None;
        };
        // Like Admin's own connection, which signed in as this login: the
        // Keychain isn't read for each job.
        let credentials = match self.connection() {
            Some(connection) => Credentials::like(&connection.spare()),
            None => way.secret.credentials()?,
        };
        // Copied: the target travels to the IO thread with the request.
        Some((
            windows::with_trusted_hosts(way.target.clone(), cx),
            credentials,
        ))
    }

    /// Opens Admin's connection as `target`'s login. The connection it
    /// replaces closes once this one is open. With `keep`, the login
    /// becomes Admin's on that saved connection once it has signed in,
    /// never before.
    fn sign_in_as(
        &mut self,
        target: Target,
        secret: Own,
        own: bool,
        keep: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        let credentials = match (&secret, keep) {
            (Own::Given(password), Some(id)) => Some(Credentials::password(Password::Remember {
                account: admin_login_account_for(id),
                // Kept in the Keychain once it has signed in.
                password: Box::clone(password),
            })),
            _ => secret.credentials(),
        };
        let Some(credentials) = credentials else {
            self.link = Link::SignIn;
            cx.notify();
            return;
        };
        let way = Box::new(Way {
            // Kept to open each job's connection as the same login.
            target: target.clone(),
            secret,
        });
        let login = Box::clone(&target.user);
        let target = windows::with_trusted_hosts(target, cx);
        let task = cx.spawn(async move |view, cx| {
            let target = target.await;
            let opening = cx.update(|cx| Connection::open(cx.global::<Io>(), target, credentials));
            let opened = opening.await;
            view.update(cx, |view, cx| {
                view.signed_in(opened, login, own, keep, way, cx);
            })
            .ok();
        });
        if self.connection().is_none() {
            self.link = Link::Opening { _task: task };
        } else {
            // Kept until the new connection answers; dropping the old
            // link would end this attempt with it.
            if let Some(sheet) = &mut self.sign_in {
                sheet.state = Step::Running;
            }
            self.switching = Some(task);
        }
        cx.notify();
    }

    fn signed_in(
        &mut self,
        opened: Result<Connection, sequelizer_pg::Error>,
        login: Box<str>,
        own: bool,
        keep: Option<i64>,
        way: Box<Way>,
        cx: &mut Context<Self>,
    ) {
        self.switching = None;
        match opened {
            Ok(connection) => {
                if let Some(id) = keep {
                    // The name crosses to the store's thread.
                    let chosen = Box::clone(&login);
                    cx.global::<Local>().send(move |store| {
                        // Unkept, Admin opens on the window's login next
                        // time and says so.
                        store.set_admin_login(id, &chosen).ok();
                    });
                }
                self.link = Link::Open {
                    connection: Box::new(connection),
                    login,
                    own,
                    way,
                };
                self.sign_in = None;
                self.access = None;
                self.read = Read::Nothing;
                self.said = None;
                self.read_access(cx);
                self.refresh(cx);
            }
            Err(error) => {
                let message: Box<str> = format!("Couldn't sign in as {login}: {error}").into();
                let connected = self.connection().is_some();
                match (&mut self.sign_in, connected) {
                    (Some(sheet), _) => sheet.state = Step::Failed(message),
                    (None, false) => self.link = Link::Failed(message),
                    (None, true) => self.said = Some(message.into()),
                }
            }
        }
        cx.notify();
    }

    /// Shows the sheet where the person gives Admin a login.
    pub(super) fn open_sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let appearance = self.appearance;
        let field = |text: &str, cx: &mut Context<Self>| {
            cx.new(|cx| TextField::new(text, cx).with_appearance(appearance))
        };
        let login = field("", cx);
        login.update(cx, |field, _| {
            field.set_placeholder("a login with the rights Admin needs");
        });
        let password = cx.new(|cx| {
            TextField::new("", cx)
                .secret()
                .with_placeholder("its password")
                .with_appearance(appearance)
        });
        let on_event = |view: &mut Self, event: &FieldEvent, cx: &mut Context<Self>| match event {
            FieldEvent::Submit => view.submit_sign_in(cx),
            FieldEvent::Changed => cx.notify(),
        };
        let events = [
            cx.subscribe_in(&login, window, move |view, _, event, _, cx| {
                on_event(view, event, cx);
            }),
            cx.subscribe_in(&password, window, move |view, _, event, _, cx| {
                on_event(view, event, cx);
            }),
        ];
        login.read(cx).focus_handle(cx).focus(window, cx);
        self.sign_in = Some(SignIn {
            login,
            password,
            keep: self.place.saved.is_some(),
            focus: cx.focus_handle(),
            state: Step::Ready,
            _events: events,
        });
        cx.notify();
    }

    pub(super) fn close_sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sign_in = None;
        self.switching = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Signs in with the typed login and password.
    pub(super) fn submit_sign_in(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sign_in else {
            return;
        };
        let login = sheet.login.read(cx).text().trim();
        if login.is_empty() || sheet.state == Step::Running {
            return;
        }
        let target = as_login(&self.place.target, login);
        // The window's own login typed again is never kept for Admin: it
        // is Admin's default already.
        let own = *login == *self.place.target.user;
        let keep = self.place.saved.filter(|_| sheet.keep && !own);
        let password: Box<str> = sheet.password.read(cx).text().into();
        if let Some(sheet) = &mut self.sign_in {
            sheet.state = Step::Running;
        }
        self.sign_in_as(target, Own::Given(password), own, keep, cx);
    }

    /// Signs Admin in as another saved connection's login.
    pub(super) fn use_sibling(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(sibling) = self.siblings.get(index) else {
            return;
        };
        let (target, id) = (self.on_database(&sibling.target), sibling.id);
        let keep = self.place.saved;
        self.sign_in_as(target, Own::Saved(id), false, keep, cx);
    }

    /// Signs Admin in as the window's login again, and forgets the one
    /// chosen for it (and its password, if one was kept).
    pub(super) fn use_own(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.place.saved {
            cx.global::<Local>().send(move |store| {
                // Nothing kept is nothing to forget.
                store.forget_admin_login(id).ok();
            });
            let forgetting = forget_secret(cx.global::<Io>(), admin_login_account_for(id));
            cx.background_executor()
                .spawn(async move {
                    // An item already gone is what was wanted.
                    forgetting.await.ok();
                })
                .detach();
        }
        self.sign_in_own(cx);
    }

    /// The sheet over the page.
    pub(super) fn sign_in_view(
        &self,
        sheet: &SignIn,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let running = sheet.state == Step::Running;
        let may = !running && !sheet.login.read(cx).text().trim().is_empty();
        let label = |text: &'static str| div().caption().text_color(rgb(palette.muted)).child(text);
        let card = div()
            .id("admin-sign-in")
            .track_focus(&sheet.focus)
            .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    view.close_sign_in(window, cx);
                }
            }))
            .w(px(520.))
            .max_w_full()
            .flex()
            .flex_col()
            .gap(px(S3))
            .p(px(S6))
            .rounded(px(RADIUS_LARGE))
            .bg(rgb(palette.work))
            .border_1()
            .border_color(rgb(palette.border))
            .shadow(popover_shadow(palette))
            .child(
                div()
                    .title()
                    .semibold()
                    .child("Sign Admin in as another login"),
            )
            .child(div().body().text_color(rgb(palette.muted)).child(format!(
                "Only Admin's own connection changes: Work tabs stay on {}. The server decides \
                 what the login may do.",
                self.place.target.user
            )))
            .children(self.sibling_rows(palette, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(label("Login"))
                    // Entity handles are cheap references.
                    .child(sheet.login.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(label("Password"))
                    .child(sheet.password.clone()),
            )
            .children(self.place.saved.map(|_| {
                div().flex().child(segmented(
                    palette,
                    "admin-keep-password",
                    [
                        (
                            true,
                            concat!("Keep it in ", crate::secrets::store_name!()),
                            None,
                        ),
                        (false, "This time only", None),
                    ],
                    sheet.keep,
                    cx,
                    |view: &mut Self, keep, _, cx| {
                        if let Some(sheet) = &mut view.sign_in {
                            sheet.keep = keep;
                        }
                        cx.notify();
                    },
                ))
            }))
            .children(match &sheet.state {
                Step::Failed(message) => Some(
                    div()
                        .body()
                        .text_color(rgb(palette.danger))
                        .debug_selector(|| "admin-sign-in-error".to_owned())
                        .child(message.to_string()),
                ),
                Step::Ready | Step::Running => None,
            })
            .child(Self::sign_in_buttons(running, may, palette, cx));
        div()
            .id("admin-sign-in-scrim")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p(px(S6))
            .bg(rgba(palette.shadow))
            .occlude()
            .child(card)
            .into_any_element()
    }

    fn sign_in_buttons(running: bool, may: bool, palette: &Palette, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .justify_end()
            .gap(px(S2))
            .child(
                Button::new("admin-sign-in-cancel", "Cancel")
                    .kind(Kind::Secondary)
                    .keys("esc")
                    .render(palette)
                    .on_click(cx.listener(|view, _, window, cx| view.close_sign_in(window, cx))),
            )
            .child(
                Button::new(
                    "admin-sign-in-go",
                    if running { "Signing in…" } else { "Sign in" },
                )
                .kind(Kind::Primary)
                .disabled(!may)
                .render(palette)
                .on_click(cx.listener(|view, _, _, cx| view.submit_sign_in(cx))),
            )
    }

    /// The logins saved for this server, each a button.
    fn sibling_rows(&self, palette: &Palette, cx: &Context<Self>) -> Option<AnyElement> {
        if self.siblings.is_empty() {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(S2))
                .pb(px(S2))
                .border_b_1()
                .border_color(rgb(palette.line))
                .child(
                    div()
                        .caption()
                        .text_color(rgb(palette.muted))
                        .child("Saved for this server"),
                )
                .children(self.siblings.iter().enumerate().map(|(index, sibling)| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(S3))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .body()
                                .child(format!("{} · saved as {}", sibling.user, sibling.name)),
                        )
                        .child(
                            Button::new(
                                SharedString::from(format!("admin-sibling-{index}")),
                                format!("Use {}", sibling.user),
                            )
                            .kind(Kind::Secondary)
                            .small()
                            .render(palette)
                            .on_click(cx.listener(
                                move |view, _, _, cx| {
                                    view.use_sibling(index, cx);
                                },
                            )),
                        )
                }))
                .into_any_element(),
        )
    }

    /// The line that says who Admin is signed in as, with a way to change
    /// it; on a limited login, the saved login that would see more.
    /// A login saved for this server that Admin could use instead, when
    /// the one it signed in as is limited: offered wherever the limit shows.
    pub(super) fn suggested_sibling(&self) -> Option<(usize, &str)> {
        let Link::Open { login, .. } = &self.link else {
            return None;
        };
        let limited = self
            .access
            .as_ref()
            .is_some_and(sequelizer_engine::admin::Access::limited);
        limited
            .then(|| {
                self.siblings
                    .iter()
                    .enumerate()
                    .find(|(_, s)| *s.user != **login)
                    .map(|(index, s)| (index, &*s.user))
            })
            .flatten()
    }

    /// "Reconnect Admin as …" for the login `suggested_sibling` finds, on
    /// any card where this login's limit shows.
    pub(super) fn reconnect_button(
        &self,
        id: &'static str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        self.suggested_sibling().map(|(index, user)| {
            Button::new(id, format!("Reconnect Admin as {user}"))
                .kind(Kind::Secondary)
                .small()
                .render(palette)
                .on_click(cx.listener(move |view, _, _, cx| view.use_sibling(index, cx)))
                .into_any_element()
        })
    }

    pub(super) fn signed_in_card(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let Link::Open { login, own, .. } = &self.link else {
            return self.not_signed_in_card(palette, cx);
        };
        let whose = if *own {
            "This window's login".to_owned()
        } else {
            format!(
                "Chosen for Admin; Work tabs stay on {}",
                self.place.target.user
            )
        };
        let suggest = self.suggested_sibling().map(|(index, _)| index);
        div()
            .flex()
            .items_center()
            .gap(px(S3))
            .p(px(S4))
            .rounded(px(RADIUS_LARGE))
            .bg(rgb(palette.work))
            .border_1()
            .border_color(rgb(palette.border))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .body()
                            .child(div().semibold().child(format!("Signed in as {login}"))),
                    )
                    .child(div().small().text_color(rgb(palette.muted)).child(
                        match suggest.and_then(|i| self.siblings.get(i)) {
                            Some(sibling) => {
                                format!("{whose}. {} is saved for this server too.", sibling.user)
                            }
                            None => format!("{whose}."),
                        },
                    )),
            )
            .children(suggest.and_then(|index| {
                self.siblings.get(index).map(|sibling| {
                    Button::new(
                        "admin-use-sibling",
                        format!("Reconnect Admin as {}", sibling.user),
                    )
                    .kind(Kind::Primary)
                    .small()
                    .render(palette)
                    .on_click(cx.listener(move |view, _, _, cx| view.use_sibling(index, cx)))
                })
            }))
            .children((!own).then(|| {
                Button::new(
                    "admin-use-own",
                    format!("Use {} again", self.place.target.user),
                )
                .kind(Kind::Quiet)
                .small()
                .render(palette)
                .on_click(cx.listener(|view, _, _, cx| view.use_own(cx)))
            }))
            .child(
                Button::new("admin-other-login", "Another login…")
                    .kind(Kind::Secondary)
                    .small()
                    .render(palette)
                    .debug_selector(|| "admin-other-login".to_owned())
                    .on_click(cx.listener(|view, _, window, cx| view.open_sign_in(window, cx))),
            )
            .into_any_element()
    }

    /// In place of the page, before Admin has a connection.
    fn not_signed_in_card(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let (title, text) = match &self.link {
            Link::SignIn => (
                "Admin needs a login to sign in with",
                format!(
                    "Admin opens a connection of its own, so a stuck query never holds up the \
                     screen meant to unstick it. This window wasn't saved, so its password \
                     wasn't kept: sign in as {} again, or as a login with more rights.",
                    self.place.target.user
                ),
            ),
            Link::Failed(message) => ("Admin couldn't connect", message.to_string()),
            Link::Opening { .. } | Link::Open { .. } => return div().into_any_element(),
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
            .child(div().body().semibold().child(title))
            .child(div().body().text_color(rgb(palette.muted)).child(text))
            .child(
                div().flex().gap(px(S2)).pt(px(S1)).child(
                    Button::new("admin-sign-in-open", "Sign in…")
                        .kind(Kind::Primary)
                        .small()
                        .render(palette)
                        .debug_selector(|| "admin-sign-in-open".to_owned())
                        .on_click(cx.listener(|view, _, window, cx| view.open_sign_in(window, cx))),
                ),
            )
            .into_any_element()
    }
}

/// The other saved connections to the server at `host:port`, each with a
/// login other than `user`; one per login.
fn siblings(
    all: &[SavedConnection],
    saved: Option<i64>,
    host: &str,
    port: u16,
    user: &str,
) -> Vec<Sibling> {
    let mut found: Vec<Sibling> = all
        .iter()
        .filter(|c| Some(c.id) != saved)
        .filter(|c| c.host.eq_ignore_ascii_case(host) && c.port == port && *c.user != *user)
        .map(|c| Sibling {
            id: c.id,
            name: c.name.clone(),
            user: c.user.clone(),
            target: windows::target_of(c),
        })
        .collect();
    found.sort_by(|a, b| a.user.cmp(&b.user));
    found.dedup_by(|a, b| a.user == b.user);
    found
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::TlsMode;
    use sequelizer_engine::{AiAccess, Engine};
    use sequelizer_store::Environment;

    use super::*;

    fn saved(id: i64, host: &str, port: u16, user: &str) -> SavedConnection {
        SavedConnection {
            id,
            name: format!("conn {id}").into(),
            engine: Engine::Postgres,
            host: host.into(),
            port,
            database: "orders".into(),
            user: user.into(),
            tls: TlsMode::Off,
            environment: Environment::starting("production").unwrap(),
            ai_access: AiAccess::SuggestOnly,
            route: None,
            server_version: None,
            last_used_at: None,
            group: sequelizer_store::Group {
                id: 1,
                name: "orders".into(),
            },
            replica: false,
            password: sequelizer_store::PasswordFrom::System,
        }
    }

    #[test]
    fn only_other_logins_on_the_same_server_are_offered_once_each() {
        let all = [
            saved(1, "db.internal", 5432, "srini_ro"),
            saved(2, "DB.internal", 5432, "srini_rw"),
            saved(3, "db.internal", 5432, "srini_rw"),
            saved(4, "db.internal", 5433, "postgres"),
            saved(5, "other", 5432, "postgres"),
            saved(6, "db.internal", 5432, "srini_ro"),
        ];
        let found = siblings(&all, Some(1), "db.internal", 5432, "srini_ro");
        let users: Vec<&str> = found.iter().map(|s| &*s.user).collect();
        assert_eq!(users, ["srini_rw"]);
    }
}
