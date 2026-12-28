//! A saved connection, shown: what it is and where it goes, its password
//! asked here once the server wants it, the database's other environments,
//! and Connect, Edit, Duplicate and Forget. It is connected to here, with
//! Cancel meanwhile, and its window opens only once the server answers; if
//! it doesn't, the card says why in plain words, and what is saved there
//! can be opened without it.

use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    App, AppContext as _, AsyncApp, AsyncWindowContext, ClickEvent, ClipboardItem, Context, Div,
    Entity, Focusable as _, IntoElement, ParentElement as _, SharedString, Stateful, Styled as _,
    Subscription, Task, WeakEntity, Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::lake::LakeCatalog;
use sequelizer_engine::way::Way;
use sequelizer_engine::{AiAccess, ConnectProblem, TlsMode};
use sequelizer_store::{
    ConnectionSettings, HistoryEntry, Joining, PasswordFrom, SavedConnection, Scope,
};

use super::form_view::{check_box, note};
use super::steps::{self, Check, CheckEvent, Who};
use super::token::{secret_label, secret_name};
use super::{Ask, Connections, plainly};
use crate::ai_switch;
use crate::assets::Icon;
use crate::db::{self, Connection, Credentials, Password, Stopped, Target};
use crate::field::TextField;
use crate::io::Io;
use crate::local::Local;
use crate::settings::ON_OFF;
use crate::theme::Palette;
use crate::theme::size::{HAIR, ICON, PAGE, RADIUS, RADIUS_LARGE, S1, S2, S3, S4, S6, TIGHT};
use crate::theme::ty::Type;
use crate::ui::{Button, Kind, dot, icon, icon_button, segmented, tip};
use crate::units;
use crate::windows::{self, Opening, Then};

/// The saved view's column: wider than the form's, for two columns of facts.
const WIDE: f32 = 840.;
/// Connect's width, "Show window" being the longest it says.
const CONNECT: f32 = 136.;
/// How many recent statements the card lists.
const RECENT: u32 = 5;

/// How connecting from the card stands.
enum State {
    Idle,
    Connecting {
        who: Who,
        _task: Task<()>,
    },
    /// It didn't connect, and `why`. Where the steps say more than that,
    /// they are taken one by one, in place.
    Failed {
        why: SharedString,
        steps: Option<Steps>,
    },
    /// Something else went wrong, and this says what.
    Problem(SharedString),
}

/// What the card is asking, one thing at a time.
pub(super) enum Asking {
    Nothing,
    /// Whether to forget it.
    Forget,
    /// Which connection its environment moves to.
    Where,
    /// What the connection is to be called.
    Name {
        field: Entity<TextField>,
        /// Why the last one typed wasn't kept.
        problem: Option<SharedString>,
        _events: Subscription,
    },
}

struct Steps {
    check: Entity<Check>,
    _events: Subscription,
    _follow: Subscription,
}

/// What this Mac keeps of the one shown.
#[derive(Default)]
struct Here {
    /// What was last run on it, newest first.
    recent: Vec<HistoryEntry>,
    /// Whether anything saved there can be opened without connecting.
    work: bool,
    /// Whether its token may change data, as its server said last.
    changes: Option<bool>,
}

/// The shown connection's card.
pub(super) struct Card {
    /// Its password, typed here once the server wants it.
    password: Entity<TextField>,
    /// The server wants the password, or turned the last one down: asked
    /// for on the card, and never before.
    wanted: Option<ConnectProblem>,
    /// What its window is to show once it opens.
    then: Then,
    /// Keep the password typed, once the server accepts it.
    remember: bool,
    /// What was pressed that asks something more, in place.
    pub(super) asking: Asking,
    here: Here,
    /// Its address was copied: the button says so until another is shown.
    copied: bool,
    state: State,
}

impl Card {
    pub(super) const fn new(password: Entity<TextField>) -> Self {
        Self {
            password,
            wanted: None,
            then: Then::AsLeft,
            remember: false,
            asking: Asking::Nothing,
            here: Here {
                recent: Vec::new(),
                work: false,
                changes: None,
            },
            copied: false,
            state: State::Idle,
        }
    }

    /// Another connection is shown: nothing of the last one stays.
    pub(super) fn reset(&mut self, cx: &mut App) {
        self.password.update(cx, |field, cx| field.set_text("", cx));
        self.wanted = None;
        self.then = Then::AsLeft;
        self.remember = false;
        self.asking = Asking::Nothing;
        self.here = Here::default();
        self.copied = false;
        self.state = State::Idle;
    }

    /// The password changed: the last try's result is stale.
    pub(super) fn typed(&mut self, cx: &mut Context<Connections>) {
        if matches!(self.state, State::Failed { .. } | State::Problem(_)) {
            self.state = State::Idle;
        }
        cx.notify();
    }

    pub(super) const fn connecting(&self) -> bool {
        matches!(self.state, State::Connecting { .. })
    }

    /// The password's field, while it is asked for.
    pub(super) fn asked_password(&self, cx: &App) -> Option<gpui::FocusHandle> {
        self.wanted
            .is_some()
            .then(|| self.password.read(cx).focus_handle(cx))
    }

    /// Whether it says why the last try failed.
    pub(super) const fn stopped(&self) -> bool {
        matches!(self.state, State::Failed { .. } | State::Problem(_))
    }

    /// Something asked of it went wrong, and `why`.
    pub(super) fn wrong(&mut self, why: SharedString) {
        self.state = State::Problem(why);
    }

    /// Its window shows `then` once it opens.
    pub(super) fn hold(&mut self, then: Then) {
        self.then = then;
    }

    /// Cancel: the connection being made is let go, and what was to be
    /// shown on it.
    pub(super) fn stop(&mut self) {
        if self.connecting() {
            self.state = State::Idle;
            self.then = Then::AsLeft;
        }
    }
}

/// `saved` as the store takes it, its password kept from now on.
fn kept(saved: &SavedConnection) -> ConnectionSettings<'_> {
    ConnectionSettings {
        name: &saved.name,
        engine: saved.engine,
        host: &saved.host,
        port: saved.port,
        database: &saved.database,
        user: &saved.user,
        tls: saved.tls,
        environment: saved.environment.id,
        ai_access: saved.ai_access,
        way: saved.way.as_ref(),
        joining: Joining::Group(saved.group.id),
        replica: saved.replica,
        password: &PasswordFrom::System,
        lake: saved.lake.as_ref(),
        file: saved.file.as_deref(),
        keys: saved.keys.as_ref(),
    }
}

/// What forgetting `saved` takes with it.
fn forgets(saved: &SavedConnection, is_last: bool) -> String {
    let (name, secret) = (saved.title(), secret_name(saved.engine).to_lowercase());
    let more = if is_last {
        " So do the questions, dashboards and notes kept for this database: \
         they can\u{2019}t be opened without it."
    } else {
        ""
    };
    format!(
        "Forget {name}? Its {secret} and keys go too.{more} The database itself isn\u{2019}t touched."
    )
}

impl Connections {
    /// Connect, on the card: its window opens once the server answers. One
    /// that has a window already is brought forward.
    pub(super) fn connect_shown(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.card.connecting() {
            return;
        }
        let Some(saved) = self.selected_connection() else {
            return;
        };
        if self.open.contains(&saved.id) {
            let id = saved.id;
            let then = std::mem::take(&mut self.card.then);
            cx.defer(move |cx| windows::open_saved(id, then, windows::Place::Here, cx));
            return;
        }
        // The attempt keeps its own copy of the settings.
        let saved = saved.clone();
        let typed = self.card.password.read(cx).text();
        let attempt = Attempt {
            typed: (self.card.wanted.is_some() && !typed.is_empty()).then(|| typed.into()),
            // One kept until now goes on being kept.
            keep: self.card.remember || saved.password == PasswordFrom::System,
            saved,
        };
        let who = Who::of(&windows::target_of(&attempt.saved));
        let task = cx.spawn_in(window, async move |page, cx| attempt.make(page, cx).await);
        self.card.state = State::Connecting { who, _task: task };
        cx.notify();
    }

    /// A connection was pressed: it is shown, and twice connects to it, as
    /// twice opens a file.
    pub(super) fn pressed(
        &mut self,
        id: i64,
        event: &ClickEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        // The second of the two finds it shown already.
        if event.click_count() == 2 && self.selected == Some(id) {
            self.connect_shown(window, cx);
        } else {
            self.select(Some(id), cx);
        }
    }

    /// It didn't connect: why, with the password asked for if that is what
    /// is missing, else the steps where they say more.
    fn card_failed(
        &mut self,
        why: String,
        target: &Target,
        stopped: Stopped,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let problem = stopped.error.connect_problem();
        let password = matches!(
            problem,
            ConnectProblem::PasswordNeeded | ConnectProblem::PasswordRefused
        );
        self.card.wanted = password.then_some(problem);
        let said = matches!(
            problem,
            ConnectProblem::Unreachable
                | ConnectProblem::UnknownHost
                | ConnectProblem::TimedOut
                | ConnectProblem::NoSuchDatabase
        );
        let steps = (!password && !said).then(|| Self::steps(target, stopped, window, cx));
        self.card.state = State::Failed {
            why: why.into(),
            steps,
        };
        if password {
            let field = self.card.password.read(cx).focus_handle(cx);
            window.focus(&field, cx);
            self.dev_password(window, cx);
        }
        // `SEQUELIZER_DEV_OFFLINE=1` presses Open without connecting a
        // second after it failed. For development, never in normal use.
        if crate::switches::var_os("SEQUELIZER_DEV_OFFLINE").is_some() {
            cx.spawn_in(window, async move |page, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                // The window closed meanwhile.
                page.update_in(cx, |page, window, cx| page.open_offline(window, cx))
                    .ok();
            })
            .detach();
        }
        cx.notify();
    }

    /// `SEQUELIZER_DEV_ASKED=<password>` types it once it is asked for, and
    /// presses Connect. For development, never in normal use.
    fn dev_password(&mut self, window: &Window, cx: &mut Context<Self>) {
        let typed = crate::switches::var("SEQUELIZER_DEV_ASKED").unwrap_or_default();
        if !typed.is_empty() && self.card.wanted == Some(ConnectProblem::PasswordNeeded) {
            self.card
                .password
                .update(cx, |field, cx| field.set_text(&typed, cx));
            self.connect_shown(window, cx);
        }
    }

    /// The steps it took, to say where it stopped.
    fn steps(target: &Target, stopped: Stopped, window: &Window, cx: &mut Context<Self>) -> Steps {
        let check = cx.new(|_| Check::stopped(target, stopped));
        let events = cx.subscribe_in(&check, window, |page, _, event: &CheckEvent, window, cx| {
            // The rest is only offered under a form.
            let CheckEvent::Trust(key) = event else {
                return;
            };
            // Copied into the job on the store's thread.
            let key = key.clone();
            cx.global::<Local>().send(move |store| {
                // A key that couldn't be stored is asked about again.
                let done = store.trust_host_key(&key);
                store.noted(done);
            });
            // The store's jobs run in order: the next try reads it.
            page.card.state = State::Idle;
            page.connect_shown(window, cx);
        });
        let follow = cx.observe(&check, |_, _, cx| cx.notify());
        Steps {
            check,
            _events: events,
            _follow: follow,
        }
    }

    #[cfg(all(test, feature = "server-tests"))]
    pub fn type_password(&self, text: &str, cx: &mut Context<Self>) {
        self.card
            .password
            .update(cx, |field, cx| field.set_text(text, cx));
    }

    #[cfg(all(test, feature = "server-tests"))]
    pub fn password_refused(&self) -> bool {
        self.card.wanted == Some(ConnectProblem::PasswordRefused) && self.card.stopped()
    }

    /// Open without connecting: this window becomes its workspace, offline.
    fn open_offline(&mut self, window: &Window, cx: &mut Context<Self>) {
        // The window keeps its own copy of the settings.
        let Some(saved) = self.selected_connection().cloned() else {
            return;
        };
        let then = std::mem::take(&mut self.card.then);
        self.card.state = State::Idle;
        self.card.wanted = None;
        let here = window.window_handle().downcast();
        cx.defer(move |cx| windows::open_from(here, Opening::Offline { saved }, then, cx));
        cx.notify();
    }

    /// Forget, confirmed: the connection, its password and its keys.
    fn forget_shown(&self, cx: &Context<Self>) {
        let Some(id) = self.selected else { return };
        let removing = cx
            .global::<Local>()
            .ask(move |store| store.forget_connection(id));
        cx.spawn(async move |page, cx| {
            // The connection first: were it to stay, so do its secrets.
            let removed = removing.await;
            let password = match removed {
                Some(Ok(_)) => {
                    let forgetting = cx.update(|cx| db::forget_password(cx.global::<Io>(), id));
                    forgetting.await
                }
                _ => Ok(()),
            };
            page.update(cx, |page, cx| {
                page.card.asking = Asking::Nothing;
                let problem: Option<SharedString> = match (password, removed) {
                    (Ok(()), Some(Ok(_))) => None,
                    (Err(error), _) => Some(format!("Its saved password stays: {error}").into()),
                    (_, Some(Err(error))) => Some(error.to_string().into()),
                    (_, None) => Some("Sequelizer’s own file isn’t available.".into()),
                };
                match problem {
                    None => page.selected = None,
                    Some(problem) => page.card.state = State::Problem(problem),
                }
                // Every Connections window lists it no more.
                cx.defer(|cx| {
                    windows::saved_changed(cx);
                    ai_switch::read_again(cx).detach();
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The saved connection shown: its database and environments, where
    /// it goes and Connect, everything kept about it, and what was last
    /// run there.
    pub(super) fn shown(&self, palette: &Palette, cx: &Context<Self>) -> Stateful<Div> {
        let column = div()
            .w(px(WIDE))
            .flex_none()
            .pt(px(S6))
            .pb(px(S6))
            .flex()
            .flex_col()
            .gap(px(PAGE));
        let column = match self.selected_connection() {
            Some(saved) => self.card(saved, column, palette, cx),
            None => column,
        };
        div()
            .id("saved-connection")
            .size_full()
            .overflow_y_scroll()
            .flex()
            // As tall as what it holds, or there is nothing to scroll.
            .items_start()
            .justify_center()
            .child(column)
    }

    fn card(
        &self,
        saved: &SavedConnection,
        column: Div,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let open = self.open.contains(&saved.id);
        let wanted = self.card.wanted.filter(|_| !open);
        let password = wanted.map(|problem| self.password_box(saved, problem, palette, cx));
        let outcome = match &self.card.state {
            State::Idle => None,
            State::Connecting { who, .. } => {
                Some(steps::connecting(who, palette).into_any_element())
            }
            // The password's box says why itself.
            State::Failed { .. } if wanted.is_some() => None,
            State::Failed { why, steps } => Some(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S3))
                    .child(down(why, palette))
                    // An entity handle is a cheap reference.
                    .children(steps.as_ref().map(|steps| steps.check.clone()))
                    .into_any_element(),
            ),
            // A cheap reference to the text.
            State::Problem(why) => Some(
                div()
                    .small()
                    .text_color(rgb(palette.danger))
                    .child(why.clone())
                    .into_any_element(),
            ),
        };
        let failed = matches!(self.card.state, State::Failed { .. });
        let offline = (!open && failed && wanted.is_none() && self.card.here.work)
            .then(|| Self::without_connecting(palette, cx));
        column
            .child(self.head(saved, palette, cx))
            .child(self.tiles(saved, palette, cx))
            .child(self.address(saved, open, palette, cx))
            .children(password)
            .children(outcome)
            .children(offline)
            .child(details(saved, self.card.here.changes, palette))
            .children(ai_switch::in_app(cx).then(|| ai_row(saved, palette, cx)))
            .child(self.recent(palette, cx))
            .child(self.actions(saved, open, palette, cx))
    }

    /// The database: its mark and name, and what is known of it.
    fn head(&self, saved: &SavedConnection, palette: &Palette, cx: &Context<Self>) -> Div {
        let all = self.saved.as_deref().unwrap_or_default();
        let members = || all.iter().filter(|s| s.group.id == saved.group.id);
        let tables = members()
            .filter_map(|s| self.tables_of(s.id))
            .max()
            .filter(|tables| *tables > 0);
        let count = members().count();
        let facts = [
            Some(saved.engine.display_name().to_owned()),
            Some(match count {
                1 => "1 environment".to_owned(),
                n => format!("{n} environments"),
            }),
            tables.map(|n| super::plural(n, "table")),
        ];
        div()
            .flex()
            .items_center()
            .gap(px(S3))
            .child(super::engine_mark(saved.engine, 40., palette))
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(self.name(saved, palette, cx))
                    .child(
                        div()
                            .small()
                            .text_color(rgb(palette.muted))
                            .child(facts.into_iter().flatten().collect::<Vec<_>>().join(" · ")),
                    ),
            )
    }

    /// The database's environments, in pipeline order, each a tile: the
    /// one shown is ringed. The last tile adds another.
    fn tiles(&self, saved: &SavedConnection, palette: &Palette, cx: &Context<Self>) -> Div {
        let all = self.saved.as_deref().unwrap_or_default();
        let members = self.in_pipeline(
            all.iter()
                .filter(|s| s.group.id == saved.group.id)
                .collect(),
        );
        let now = now();
        let tiles = members.into_iter().map(|member| {
            let id = member.id;
            let on = id == saved.id;
            let open = self.open.contains(&id);
            let when = if open {
                "Open now".to_owned()
            } else {
                member
                    .last_used_at
                    .and_then(|at| u64::try_from(at).ok())
                    .map_or_else(|| "Not opened yet".to_owned(), |at| units::ago(now, at))
            };
            tile(palette, on)
                .id(("environment", u64::try_from(id).unwrap_or_default()))
                .cursor_pointer()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(TIGHT))
                        .child(dot(palette.hue(member.environment.hue), 8.))
                        .child(div().min_w_0().medium().truncate().child(member.place())),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(S1))
                        .caption()
                        .text_color(rgb(palette.muted))
                        .child(member.environment.protection.display_name())
                        .child("·")
                        .child(
                            div()
                                .truncate()
                                .when(open, |d| d.text_color(rgb(palette.ok)))
                                .child(when),
                        ),
                )
                .on_click(cx.listener(move |page, event: &ClickEvent, window, cx| {
                    page.pressed(id, event, window, cx);
                }))
        });
        let add = tile(palette, false)
            .id("add-environment")
            .border_dashed()
            .cursor_pointer()
            .justify_center()
            .text_color(rgb(palette.muted))
            .hover(|s| s.opacity(0.8))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(TIGHT))
                    .child(icon(Icon::Plus, 12., palette.muted))
                    .child("Add environment"),
            )
            .on_click(cx.listener(|page, _, window, cx| page.add_environment(window, cx)));
        div()
            .flex()
            .flex_wrap()
            .gap(px(S2))
            .children(tiles)
            .child(add)
    }

    /// Where it goes, as one address to read or copy, and Connect.
    fn address(
        &self,
        saved: &SavedConnection,
        open: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let busy = self.card.connecting();
        let connect = if busy {
            "Cancel"
        } else if open && self.holds == self.selected {
            "Go back to it"
        } else if open {
            "Show window"
        } else if matches!(self.card.state, State::Failed { .. }) && self.card.wanted.is_none() {
            "Try again"
        } else {
            "Connect"
        };
        let (copy, copy_color) = if self.card.copied {
            (Icon::Check, palette.ok)
        } else {
            (Icon::Copy, palette.muted)
        };
        let strip = div()
            .h(px(40.))
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .overflow_hidden()
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(palette.line))
            .bg(rgb(palette.input))
            // The environment's colour: which one this goes to, at a glance.
            .child(
                div()
                    .w(px(4.))
                    .h_full()
                    .flex_none()
                    .bg(rgb(palette.hue(saved.environment.hue))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px(px(S3))
                    .mono()
                    .truncate()
                    .child(url(saved)),
            )
            .child(
                div().flex_none().pr(px(TIGHT)).child(
                    icon_button("copy-address", copy, copy_color, palette)
                        .tooltip(tip("Copy the address, without its password", None))
                        .on_click(cx.listener(|page, _, _, cx| page.copy_shown(cx))),
                ),
            );
        div().flex().items_center().gap(px(S2)).child(strip).child(
            Button::new("connect-saved", connect)
                .kind(if busy { Kind::Secondary } else { Kind::Primary })
                .render(palette)
                .debug_selector(|| "connect-saved".to_owned())
                .h(px(40.))
                // As wide whatever it says: the address beside it stays.
                .w(px(CONNECT))
                .justify_center()
                .on_click(cx.listener(|page, _, window, cx| {
                    if page.card.connecting() {
                        page.card.stop();
                        cx.notify();
                    } else {
                        page.connect_shown(window, cx);
                    }
                })),
        )
    }

    /// The way to what is saved there while its server doesn't answer.
    fn without_connecting(palette: &Palette, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .items_center()
            .gap(px(S2))
            .child(
                Button::new("open-offline", "Open without connecting")
                    .small()
                    .render(palette)
                    .debug_selector(|| "open-offline".to_owned())
                    .on_click(cx.listener(|page, _, window, cx| page.open_offline(window, cx))),
            )
            .child(
                div()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child("Your saved queries, questions and conversations, until it’s back."),
            )
    }

    /// Its password, asked here, and whether to keep it from now on.
    fn password_box(
        &self,
        saved: &SavedConnection,
        problem: ConnectProblem,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let refused = problem == ConnectProblem::PasswordRefused;
        let why = plainly(problem, &windows::target_of(saved), "");
        let kept = saved.password == PasswordFrom::System;
        div()
            .debug_selector(|| "saved-password".to_owned())
            .flex()
            .flex_col()
            .gap(px(S3))
            .p(px(PAGE))
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(palette.line))
            .child(secret_label(saved.engine, palette))
            .child(
                div()
                    .rounded(px(RADIUS))
                    .border_1()
                    .border_color(if refused {
                        rgb(palette.danger).into()
                    } else {
                        gpui::transparent_black()
                    })
                    // An entity handle is a cheap reference.
                    .child(self.card.password.clone()),
            )
            .child(
                div()
                    .small()
                    .text_color(rgb(if refused {
                        palette.danger
                    } else {
                        palette.muted
                    }))
                    .child(why),
            )
            .when(kept, |d| {
                d.child(note(palette, "It is kept on this Mac once it works."))
            })
            .when(!kept, |d| {
                d.child(
                    div()
                        .id("remember-saved")
                        .flex()
                        .items_center()
                        .gap(px(S2))
                        .small()
                        .cursor_pointer()
                        .child(check_box(self.card.remember, palette))
                        .child("Remember it on this Mac")
                        .on_click(cx.listener(|page, _, _, cx| {
                            page.card.remember = !page.card.remember;
                            cx.notify();
                        })),
                )
            })
    }

    /// What was last run there: one pressed opens it there, unrun.
    fn recent(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let now = now();
        let rows = self.card.here.recent.iter().enumerate().map(|(at, entry)| {
            let when = u64::try_from(entry.ran_at)
                .map_or_else(|_| String::new(), |ran| units::ago(now, ran));
            let found = match (&entry.error, entry.rows) {
                (Some(_), _) => Some(("failed".to_owned(), palette.danger)),
                (None, Some(rows)) => Some((super::plural(rows, "row"), palette.muted)),
                (None, None) => None,
            };
            div()
                .id(("recent", at))
                .h(px(32.))
                .flex()
                .items_center()
                .gap(px(S3))
                .px(px(S3))
                .rounded(px(RADIUS))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(palette.hover)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .small()
                        .mono()
                        .truncate()
                        .child(one_line(&entry.sql)),
                )
                .children(found.map(|(found, color)| {
                    div()
                        .flex_none()
                        .caption()
                        .tabular()
                        .text_color(rgb(color))
                        .child(found)
                }))
                .child(
                    div()
                        .w(px(72.))
                        .flex_none()
                        .flex()
                        .justify_end()
                        .caption()
                        .tabular()
                        .text_color(rgb(palette.muted))
                        .child(when),
                )
                .on_click(cx.listener(move |page, _, window, cx| page.pick_up_at(at, window, cx)))
        });
        let empty = self.card.here.recent.is_empty().then(|| {
            div().px(px(S3)).child(note(
                palette,
                "Nothing run here yet. What you run shows up here, to pick up where you left off.",
            ))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(S1))
            .child(
                div()
                    .px(px(S3))
                    .pb(px(S1))
                    .caption()
                    .medium()
                    .text_color(rgb(palette.muted))
                    .child("Last run here"),
            )
            .children(rows)
            .children(empty)
    }

    /// Whether `saved` is the only way left to its database.
    pub(super) fn is_last_of(&self, saved: &SavedConnection) -> bool {
        let mut all = self.saved.iter().flatten();
        !all.any(|other| other.id != saved.id && other.group.id == saved.group.id)
    }

    /// Edit, Duplicate and Forget; Forget is asked about in the same place.
    fn actions(
        &self,
        saved: &SavedConnection,
        open: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let id = saved.id;
        let line = div()
            .h(px(36.))
            .flex()
            .items_center()
            .gap(px(S2))
            .pt(px(S3))
            .border_t_1()
            .border_color(rgb(palette.line));
        if matches!(self.card.asking, Asking::Where) {
            return self.moving(saved, palette, cx);
        }
        if matches!(self.card.asking, Asking::Forget) {
            return line
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(note(palette, forgets(saved, self.is_last_of(saved)))),
                )
                .child(
                    Button::new("keep-saved", "Keep it")
                        .render(palette)
                        .on_click(cx.listener(|page, _, _, cx| {
                            page.ask_nothing(cx);
                        })),
                )
                .child(
                    Button::new("forget-saved", "Forget")
                        .render(palette)
                        .text_color(rgb(palette.danger))
                        .on_click(cx.listener(|page, _, _, cx| page.forget_shown(cx))),
                );
        }
        line.child(
            Button::new("edit-saved", "Edit")
                .icon(Icon::Edit)
                .render(palette)
                .on_click(cx.listener(move |page, _, window, cx| {
                    page.show(Ask::Edit(id), window, cx);
                })),
        )
        .child(
            Button::new("duplicate-saved", "Duplicate")
                .icon(Icon::Copy)
                .render(palette)
                .on_click(cx.listener(|page, _, window, cx| page.duplicate_shown(window, cx))),
        )
        .children(self.can_move(saved).then(|| {
            Button::new("move-saved", "Move…")
                .render(palette)
                .tooltip(tip("To another connection", None))
                .on_click(cx.listener(|page, _, _, cx| {
                    page.card.asking = Asking::Where;
                    cx.notify();
                }))
        }))
        // Beside the connection this window holds, which Connect replaces.
        .children((self.over && !open).then(|| {
            Button::new("open-new-window", "Open in a new window")
                .icon(Icon::Out)
                .render(palette)
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.defer(move |cx| {
                        windows::open_saved(id, Then::AsLeft, windows::Place::New, cx);
                    });
                }))
        }))
        .child(div().flex_1())
        // Only with its window closed: an open one still uses it.
        .when(!open, |d| {
            d.child(
                Button::new("ask-forget", "Forget…")
                    .icon(Icon::Trash)
                    .render(palette)
                    .text_color(rgb(palette.danger))
                    .on_click(cx.listener(|page, _, _, cx| {
                        page.card.asking = Asking::Forget;
                        cx.notify();
                    })),
            )
        })
        .when(open, |d| {
            d.child(note(palette, "Close its window to forget it."))
        })
    }

    /// A copy of the one shown, on the form: a connection of its own like
    /// it.
    fn duplicate_shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The form edits its own copy.
        let Some(original) = self.selected_connection().cloned() else {
            return;
        };
        self.open_form(Some(original), true, window, cx, |_, _| {});
    }

    /// Another environment of the database shown, on the form: a copy of
    /// the one shown that asks where it is, starting in the first
    /// environment the database has none in.
    pub(super) fn add_environment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The form edits its own copy.
        let Some(original) = self.selected_connection().cloned() else {
            return;
        };
        // Copied: the original moves into the form.
        let database = original.group.clone();
        let group = database.id;
        let used = |id: i64| {
            self.saved
                .iter()
                .flatten()
                .any(|s| s.group.id == group && s.environment.id == id)
        };
        let next = self.environments.iter().map(|e| e.id).find(|id| !used(*id));
        self.open_form(Some(original), true, window, cx, |form, cx| {
            form.make_environment(next, &database, cx);
        });
    }

    /// The address to the clipboard, never with a password.
    fn copy_shown(&mut self, cx: &mut Context<Self>) {
        let Some(saved) = self.selected_connection() else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(url(saved)));
        self.card.copied = true;
        cx.notify();
    }

    /// What was last run on the one shown and whether anything is saved
    /// there, read for its card.
    pub(super) fn load_recent(&self, cx: &Context<Self>) {
        let Some(saved) = self.selected_connection() else {
            return;
        };
        // The scope's names, copied for the store's thread.
        let (id, name, database) = (saved.id, saved.name.clone(), saved.database.clone());
        let (group, talks) = (saved.group.id, ai_switch::on(Some(id), cx));
        let reading = cx.global::<Local>().ask(move |store| {
            let here = Scope {
                connection: &name,
                database: &database,
            };
            let team = Scope {
                connection: &sequelizer_store::database_key(group),
                database: "",
            };
            Ok::<_, sequelizer_store::Error>(Here {
                recent: store.history(here, None, RECENT)?,
                work: store.has_work(id, team, here, talks)?,
                changes: store
                    .setting(&db::token_key(id))?
                    .map(|kept| &*kept == "changes"),
            })
        });
        cx.spawn(async move |page, cx| {
            let Some(Ok(here)) = reading.await else {
                return;
            };
            page.update(cx, |page, cx| {
                if page.selected == Some(id) {
                    page.card.here = here;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// A recent statement, pressed: its connection's window, with the
    /// statement in a new tab, unrun.
    fn pick_up_at(&mut self, index: usize, window: &Window, cx: &mut Context<Self>) {
        let Some(entry) = self.card.here.recent.get(index) else {
            return;
        };
        // The window keeps its own copy of the text.
        let then = Then::Write {
            sql: entry.sql.clone(),
            from: None,
        };
        self.card.hold(then);
        self.connect_shown(window, cx);
    }
}

/// Whether AI is on for it, and what it does there. Not shown while AI is
/// off in the whole app.
fn ai_row(saved: &SavedConnection, palette: &Palette, cx: &Context<Connections>) -> Div {
    let on = ai_switch::on(Some(saved.id), cx);
    let said = match saved.ai_access {
        _ if !on => {
            "Off: Converse isn’t there, and nothing about this database is sent. Your conversations stay."
        }
        AiAccess::SuggestOnly => "Suggests SQL; only you run it.",
        AiAccess::Read => "May read, in a read-only session.",
        AiAccess::DraftWrites => "May read, and draft writes you approve.",
    };
    let id = saved.id;
    div()
        .flex()
        .items_center()
        .gap(px(S4))
        .px(px(PAGE))
        .py(px(S3))
        .rounded(px(RADIUS_LARGE))
        .border_1()
        .border_color(rgb(palette.line))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(div().medium().child("AI on this connection"))
                .child(div().small().text_color(rgb(palette.muted)).child(said)),
        )
        .children(
            ai_switch::trouble(cx)
                .map(|why| div().small().text_color(rgb(palette.danger)).child(why)),
        )
        .child(div().flex_none().child(segmented(
            palette,
            "saved-ai",
            ON_OFF,
            on,
            cx,
            move |page, on, _, cx| {
                let all = page.saved.as_deref().unwrap_or_default();
                if let Some(saved) = all.iter().find(|saved| saved.id == id) {
                    // The change's own copy: it is made on the store's thread.
                    ai_switch::turn_connection(saved.clone(), on, cx);
                }
            },
        )))
}

/// One fact on a saved connection's page; `quiet` for one that says there
/// is none.
fn fact(name: &'static str, value: String, mono: bool, quiet: bool, palette: &Palette) -> Div {
    div()
        .h(px(24.))
        .flex()
        .items_center()
        .gap(px(S3))
        .child(
            div()
                .w(px(88.))
                .flex_none()
                .small()
                .text_color(rgb(palette.muted))
                .child(name),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .when(mono, Type::mono)
                .when(quiet, |d| d.text_color(rgb(palette.muted)))
                .child(value),
        )
}

/// Everything kept about it, without opening the form; `changes`: whether
/// its token could change data when it was last opened.
fn details(saved: &SavedConnection, changes: Option<bool>, palette: &Palette) -> Div {
    let by_token = saved.engine.takes_token();
    let fact = |name, value, mono, quiet| fact(name, value, mono, quiet, palette);
    let password: String = match &saved.password {
        PasswordFrom::System => "Kept on this Mac".into(),
        PasswordFrom::Ask => "Asked each time, never kept".into(),
        PasswordFrom::Cloud(login) => login.described(),
    };
    let encryption = match saved.tls {
        TlsMode::Off => "Off",
        TlsMode::Require => "Required",
        TlsMode::Verify => "Required, and the server verified",
    };
    let tunnel = saved.way.as_ref().map(Way::described);
    let server = saved
        .server_version
        .as_ref()
        .map(|v| format!("{} {v}", saved.engine.display_name()));
    let column = || div().flex_1().min_w_0().flex().flex_col().gap(px(S1));
    let lists = saved.lake.as_ref().map(|lake| {
        fact(
            "Listed in",
            lake.catalog.display_name().to_owned(),
            false,
            false,
        )
    });
    let with = if saved.path().is_some() && !saved.engine.takes_token() {
        "Opened with"
    } else {
        "Server"
    };
    let opened = match server {
        Some(server) => fact(with, server, false, false),
        None => fact(with, "Not opened yet".to_owned(), false, true),
    };
    // A lake says how its files are reached where a server has a tunnel.
    let files = if saved.lake.is_some() {
        "Its files"
    } else {
        "Files in a store"
    };
    let through = match tunnel {
        _ if saved.engine.takes_token() => None,
        _ if saved.engine.is_file() && saved.keys.is_none() => None,
        _ if saved.engine.reads_stores() => Some(match &saved.keys {
            Some(keys) => fact(files, keys.described(), false, false),
            None => fact(files, "No key needed".to_owned(), false, true),
        }),
        Some(way) => Some(fact("Through", way, false, false)),
        None => Some(fact("Through", "Nothing: directly".to_owned(), false, true)),
    };
    let (left, right) = match saved.path() {
        Some(path) => (
            column()
                .children(lists)
                .child(fact(
                    if by_token { "URL" } else { "File" },
                    path.to_owned(),
                    true,
                    false,
                ))
                .children(by_token.then(|| {
                    let may = match changes {
                        Some(true) => " · can change data",
                        Some(false) => " · only reads",
                        None => "",
                    };
                    fact("Auth token", format!("{password}{may}"), false, false)
                })),
            column().children(through).child(opened),
        ),
        None => (
            column()
                .children(lists)
                .child(fact("Host", windows::place_of(saved), true, false))
                .child(fact("Database", saved.database.to_string(), true, false))
                .child(fact("User", saved.user.to_string(), true, false))
                .child(fact("Password", password, false, false)),
            column()
                .child(fact("Encryption", encryption.to_owned(), false, false))
                .children(through)
                .child(opened),
        ),
    };
    div()
        .flex()
        .gap(px(S6))
        .px(px(PAGE))
        .py(px(S4))
        .rounded(px(RADIUS_LARGE))
        .border_1()
        .border_color(rgb(palette.line))
        .child(left)
        .child(right)
}

/// An environment's tile, ringed when it is the one shown.
fn tile(palette: &Palette, on: bool) -> Div {
    div()
        .w(px(160.))
        .h(px(56.))
        .flex_none()
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(HAIR))
        .px(px(S3))
        .rounded(px(RADIUS_LARGE))
        .border_1()
        .border_color(rgb(if on { palette.accent } else { palette.line }))
        .when(on, |d| d.bg(rgb(palette.dock)))
}

/// Where `saved` goes, as a URL, or a lake as `ATTACH` takes it; never
/// with a password.
fn url(saved: &SavedConnection) -> String {
    if let Some(path) = &saved.file {
        return if saved.engine.takes_token() {
            path.to_string()
        } else {
            format!("{}:{path}", saved.engine.url_scheme())
        };
    }
    match saved.lake.as_ref().map(|lake| &lake.catalog) {
        Some(LakeCatalog::DuckDb { path }) => return format!("ducklake:{path}"),
        Some(LakeCatalog::Sqlite { path }) => return format!("ducklake:sqlite:{path}"),
        Some(LakeCatalog::Postgres { .. }) => {
            return format!(
                "ducklake:postgres:host={} port={} user={} dbname={}",
                saved.host, saved.port, saved.user, saved.database
            );
        }
        None => {}
    }
    format!(
        "{}://{}@{}:{}/{}",
        saved.engine.url_scheme(),
        saved.user,
        saved.host,
        saved.port,
        saved.database
    )
}

/// A statement on one line: its whitespace closed up, cut to what a row
/// can show.
fn one_line(sql: &str) -> String {
    sql.split_whitespace()
        .flat_map(|word| [" ", word])
        .skip(1)
        .flat_map(str::chars)
        .take(160)
        .collect()
}

/// Seconds since 1970, for "2 h ago".
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Why it didn't connect, where the person pressed Connect.
fn down(why: &SharedString, palette: &Palette) -> Div {
    div()
        .debug_selector(|| "saved-down".to_owned())
        .flex()
        .items_center()
        .gap(px(S3))
        .px(px(S4))
        .py(px(S3))
        .rounded(px(RADIUS_LARGE))
        .bg(rgb(palette.pending))
        .text_color(rgb(palette.warning))
        .child(icon(Icon::Alert, ICON, palette.warning))
        // A cheap reference to the text.
        .child(div().flex_1().min_w_0().child(why.clone()))
}

/// One press of Connect.
struct Attempt {
    saved: SavedConnection,
    /// The password typed on the card, once the server wanted it.
    typed: Option<Box<str>>,
    /// Keep it, once the server accepts it.
    keep: bool,
}

impl Attempt {
    /// Connects, and only then keeps the password if asked to and turns
    /// the window into the connection's. Dropped, it is cancelled.
    async fn make(self, page: WeakEntity<Connections>, cx: &mut AsyncWindowContext) {
        let Self { saved, typed, keep } = self;
        let Ok(ready) = cx.update(|_, cx| windows::prepared(windows::target_of(&saved), cx)) else {
            return;
        };
        let target = ready.await;
        // A copy for each try: the typed password, the rest as kept.
        let credentials = || {
            let kept = Credentials::of(&saved);
            match &typed {
                Some(typed) => Credentials {
                    password: Password::Given(typed.clone()),
                    ..kept
                },
                None => kept,
            }
        };
        // The target goes to the IO thread; the steps may need it again.
        let going = target.clone();
        let Ok(opening) =
            cx.update(|_, cx| Connection::open_saying(cx.global::<Io>(), going, credentials()))
        else {
            return;
        };
        let connection = match opening.await {
            Ok(connection) => connection,
            Err(stopped) => {
                let error = &stopped.error;
                let why = plainly(error.connect_problem(), &target, &error.to_string());
                page.update_in(cx, |page, window, cx| {
                    page.card_failed(why, &target, stopped, window, cx);
                })
                // The window closed meanwhile.
                .ok();
                return;
            }
        };
        let saved = match typed {
            Some(typed) if keep => remembered(saved, typed, cx).await,
            _ => saved,
        };
        page.update_in(cx, |page, window, cx| {
            let then = std::mem::take(&mut page.card.then);
            page.card.reset(cx);
            let opening = Opening::Open {
                saved,
                connection: Box::new(connection),
                new: false,
            };
            let here = window.window_handle().downcast();
            cx.defer(move |cx| {
                windows::open_from(here, opening, then, cx);
                windows::saved_changed(cx);
            });
            cx.notify();
        })
        // The window closed meanwhile: the connection goes with it.
        .ok();
    }
}

/// `saved`, its password kept from now on. If either the store or the
/// secrets can't take it, it stays asked each time.
async fn remembered(saved: SavedConnection, typed: Box<str>, cx: &AsyncApp) -> SavedConnection {
    let id = saved.id;
    let keeping = cx.update(|cx| db::keep_password(cx.global::<Io>(), id, typed));
    if keeping.await.is_err() {
        return saved;
    }
    // The store's thread gets its own copy of the settings.
    let for_store = saved.clone();
    let saving = cx.update(|cx| {
        cx.global::<Local>()
            .ask(move |store| store.save_connection(Some(id), &kept(&for_store)))
    });
    match saving.await {
        Some(Ok(_)) => SavedConnection {
            password: PasswordFrom::System,
            ..saved
        },
        Some(Err(_)) | None => saved,
    }
}
