//! A saved connection, shown: what it is and where it goes, its password
//! asked here when it isn't kept, the database's other environments, and
//! Connect, Edit, Duplicate and Forget. A password typed here is tried
//! first; if the server turns the connection down, the steps say where,
//! in place.

use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    App, AppContext as _, AsyncApp, ClipboardItem, Context, Div, Entity, IntoElement,
    ParentElement as _, SharedString, Stateful, Styled as _, Subscription, Task, WeakEntity,
    Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::{AiAccess, ConnectProblem, TlsMode};
use sequelizer_store::{
    ConnectionSettings, HistoryEntry, Joining, PasswordFrom, SavedConnection, Scope,
};

use super::form_view::{check_box, label, note};
use super::steps::{self, Check, CheckEvent, Who};
use super::{Ask, Connections};
use crate::ai_switch;
use crate::assets::Icon;
use crate::db::{self, Connection, Credentials, Password, Target};
use crate::field::TextField;
use crate::io::Io;
use crate::local::Local;
use crate::settings::ON_OFF;
use crate::theme::size::{RADIUS, RADIUS_LARGE, S1, S2, S3, S4, S6};
use crate::theme::ty::Type;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind, dot, icon, icon_button, segmented, tip};
use crate::units;
use crate::windows::{self, Opening};

/// The saved view's column: wider than the form's, for two columns of facts.
const WIDE: f32 = 840.;
/// How many recent statements the card lists.
const RECENT: u32 = 5;

/// How connecting from the card stands.
enum State {
    Idle,
    Connecting {
        who: Who,
        _task: Task<()>,
    },
    /// It didn't connect: taken step by step, in place.
    Failed {
        check: Entity<Check>,
        _events: Subscription,
        _follow: Subscription,
    },
    /// Something else went wrong, and this says what.
    Problem(SharedString),
}

/// The shown connection's card.
pub(super) struct Card {
    /// Its password, typed here when it isn't kept.
    password: Entity<TextField>,
    /// Keep the password typed, once the server accepts it.
    remember: bool,
    /// Forget was pressed: asked about in place.
    forgetting: bool,
    /// What was last run on it, newest first.
    recent: Vec<HistoryEntry>,
    /// Its address was copied: the button says so until another is shown.
    copied: bool,
    state: State,
}

impl Card {
    pub(super) const fn new(password: Entity<TextField>) -> Self {
        Self {
            password,
            remember: false,
            forgetting: false,
            recent: Vec::new(),
            copied: false,
            state: State::Idle,
        }
    }

    /// Another connection is shown: nothing of the last one stays.
    pub(super) fn reset(&mut self, cx: &mut App) {
        self.password.update(cx, |field, cx| field.set_text("", cx));
        self.remember = false;
        self.forgetting = false;
        self.recent.clear();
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

    pub(super) fn set_appearance(&self, appearance: Appearance, cx: &mut App) {
        self.password
            .update(cx, |field, cx| field.set_appearance(appearance, cx));
        if let State::Failed { check, .. } = &self.state {
            check.update(cx, |check, cx| check.set_appearance(appearance, cx));
        }
    }

    /// Whether the last try was turned down for its password.
    fn refused(&self, cx: &App) -> bool {
        match &self.state {
            State::Failed { check, .. } => matches!(
                check.read(cx).problem(),
                Some(ConnectProblem::PasswordRefused | ConnectProblem::PasswordNeeded)
            ),
            _ => false,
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
        route: saved.route.as_ref(),
        joining: Joining::Group(saved.group.id),
        replica: saved.replica,
        password: &PasswordFrom::System,
    }
}

impl Connections {
    /// Connect, on the card: a password typed here is tried here; else the
    /// connection's window opens and connects with what is kept.
    pub(super) fn connect_shown(&mut self, cx: &mut Context<Self>) {
        if self.card.connecting() {
            return;
        }
        let Some(saved) = self.selected_connection() else {
            return;
        };
        // The window, or the attempt, keeps its own copy of the settings.
        let saved = saved.clone();
        let typed: Box<str> = self.card.password.read(cx).text().into();
        let asked = saved.password == PasswordFrom::Ask && !self.open.contains(&saved.id);
        if !asked || typed.is_empty() {
            cx.defer(move |cx| windows::open_saved(saved, None, cx));
            return;
        }
        let target = windows::target_of(&saved);
        let who = Who::of(&target);
        let remember = self.card.remember;
        let task = cx.spawn(async move |page, cx| {
            attempt(saved, target, typed, remember, page, cx).await;
        });
        self.card.state = State::Connecting { who, _task: task };
        cx.notify();
    }

    /// It didn't connect: taken step by step, in place.
    fn card_failed(&mut self, target: Target, credentials: Credentials, cx: &mut Context<Self>) {
        let appearance = self.appearance;
        let check = cx.new(|cx| Check::start(target, credentials, appearance, cx));
        let events = cx.subscribe(&check, |page, _, event: &CheckEvent, cx| {
            let CheckEvent::Trust {
                host,
                port,
                fingerprint,
            } = event;
            // Copied into the job on the store's thread.
            let (host, port, fingerprint) = (host.clone(), *port, fingerprint.clone());
            cx.global::<Local>().send(move |store| {
                // A key that couldn't be stored is asked about again.
                store.trust_host_key(&host, port, &fingerprint).ok();
            });
            // The store's jobs run in order: the next try reads it.
            page.card.state = State::Idle;
            page.connect_shown(cx);
        });
        let follow = cx.observe(&check, |_, _, cx| cx.notify());
        self.card.state = State::Failed {
            check,
            _events: events,
            _follow: follow,
        };
        cx.notify();
    }

    /// Forget, confirmed: the connection, its password and its keys.
    fn forget_shown(&self, cx: &Context<Self>) {
        let Some(id) = self.selected else { return };
        let forgetting = db::forget_password(cx.global::<Io>(), id);
        let removing = cx
            .global::<Local>()
            .ask(move |store| store.forget_connection(id));
        cx.spawn(async move |page, cx| {
            let (password, removed) = (forgetting.await, removing.await);
            page.update(cx, |page, cx| {
                page.card.forgetting = false;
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
            .pt(px(28.))
            .pb(px(24.))
            .flex()
            .flex_col()
            .gap(px(20.));
        let column = match self.selected_connection() {
            Some(saved) => self.card(saved, column, palette, cx),
            None => column,
        };
        div()
            .id("saved-connection")
            .size_full()
            .overflow_y_scroll()
            .flex()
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
        // A window that is open has its password already.
        let asks = saved.password == PasswordFrom::Ask && !open;
        let refused = self.card.refused(cx);
        let password = asks.then(|| self.password_box(saved, refused, palette, cx));
        let outcome = match &self.card.state {
            State::Idle => None,
            State::Connecting { who, .. } => {
                Some(steps::connecting(who, palette).into_any_element())
            }
            // An entity handle is a cheap reference.
            State::Failed { check, .. } => Some(check.clone().into_any_element()),
            // A cheap reference to the text.
            State::Problem(why) => Some(
                div()
                    .small()
                    .text_color(rgb(palette.danger))
                    .child(why.clone())
                    .into_any_element(),
            ),
        };
        column
            .child(self.head(saved, palette))
            .child(self.tiles(saved, palette, cx))
            .child(self.address(saved, open, palette, cx))
            .children(password)
            .children(outcome)
            .child(details(saved, palette))
            .children(ai_switch::in_app(cx).then(|| ai_row(saved, palette, cx)))
            .child(self.recent(palette, cx))
            .child(self.actions(saved, open, palette, cx))
    }

    /// The database: its mark and name, and what is known of it.
    fn head(&self, saved: &SavedConnection, palette: &Palette) -> Div {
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
                    .child(
                        div()
                            .headline()
                            .truncate()
                            .child(SharedString::from(saved.group.name.to_string())),
                    )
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
            let name = if member.replica {
                format!("{} replica", member.environment.name)
            } else {
                member.environment.name.to_string()
            };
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
                        .gap(px(6.))
                        .child(dot(palette.hue(member.environment.hue), 8.))
                        .child(div().min_w_0().medium().truncate().child(name)),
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
                .on_click(cx.listener(move |page, _, _, cx| page.select(Some(id), cx)))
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
                    .gap(px(6.))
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
            "Connecting…"
        } else if open {
            "Show window"
        } else if matches!(self.card.state, State::Failed { .. }) {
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
                div().flex_none().pr(px(6.)).child(
                    icon_button("copy-address", copy, copy_color, palette)
                        .tooltip(tip(
                            "Copy the address, without its password",
                            None,
                            self.appearance,
                        ))
                        .on_click(cx.listener(|page, _, _, cx| page.copy_shown(cx))),
                ),
            );
        div().flex().items_center().gap(px(S2)).child(strip).child(
            Button::new("connect-saved", connect)
                .kind(Kind::Primary)
                .disabled(busy)
                .render(palette)
                .h(px(40.))
                .px(px(20.))
                .when(!busy, |d| {
                    d.on_click(cx.listener(|page, _, _, cx| page.connect_shown(cx)))
                }),
        )
    }

    /// Its password, asked here, and whether to keep it from now on.
    fn password_box(
        &self,
        saved: &SavedConnection,
        refused: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .p(px(20.))
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(palette.line))
            .child(label(palette, "Password", None))
            .child(
                div()
                    .rounded(px(7.))
                    .border_1()
                    .border_color(if refused {
                        rgb(palette.danger).into()
                    } else {
                        gpui::transparent_black()
                    })
                    // An entity handle is a cheap reference.
                    .child(self.card.password.clone()),
            )
            .children(refused.then(|| {
                div().small().text_color(rgb(palette.danger)).child(format!(
                    "The server turned this password down for {}.",
                    saved.user
                ))
            }))
            .child(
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
    }

    /// What was last run there: one pressed opens it there, unrun.
    fn recent(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let now = now();
        let rows = self.card.recent.iter().enumerate().map(|(at, entry)| {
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
                .on_click(cx.listener(move |page, _, _, cx| page.pick_up_at(at, cx)))
        });
        let empty = self.card.recent.is_empty().then(|| {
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
        if self.card.forgetting {
            return line
                .child(div().flex_1().min_w_0().child(note(
                    palette,
                    format!(
                        "Forget {}? Its password and keys go too. The database itself isn’t touched.",
                        saved.name
                    ),
                )))
                .child(
                    Button::new("keep-saved", "Keep it")
                        .small()
                        .render(palette)
                        .on_click(cx.listener(|page, _, _, cx| {
                            page.card.forgetting = false;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("forget-saved", "Forget")
                        .small()
                        .render(palette)
                        .text_color(rgb(palette.danger))
                        .on_click(cx.listener(|page, _, _, cx| page.forget_shown(cx))),
                );
        }
        line.child(
            Button::new("edit-saved", "Edit")
                .icon(Icon::Edit)
                .small()
                .render(palette)
                .on_click(cx.listener(move |page, _, window, cx| {
                    page.show(Ask::Edit(id), window, cx);
                })),
        )
        .child(
            Button::new("duplicate-saved", "Duplicate")
                .icon(Icon::Copy)
                .small()
                .render(palette)
                .on_click(cx.listener(|page, _, window, cx| page.duplicate_shown(window, cx))),
        )
        .child(div().flex_1())
        // Only with its window closed: an open one still uses it.
        .when(!open, |d| {
            d.child(
                Button::new("ask-forget", "Forget…")
                    .icon(Icon::Trash)
                    .small()
                    .render(palette)
                    .text_color(rgb(palette.danger))
                    .on_click(cx.listener(|page, _, _, cx| {
                        page.card.forgetting = true;
                        cx.notify();
                    })),
            )
        })
        .when(open, |d| {
            d.child(note(palette, "Close its window to forget it."))
        })
    }

    /// A copy of the one shown, on the form: another environment of its
    /// database, or a connection like it.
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
        let group = original.group.id;
        let used = |id: i64| {
            self.saved
                .iter()
                .flatten()
                .any(|s| s.group.id == group && s.environment.id == id)
        };
        let next = self.environments.iter().map(|e| e.id).find(|id| !used(*id));
        // Copied: the original moves into the form.
        let database = original.group.name.clone();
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

    /// What was last run on the one shown, read for its card.
    pub(super) fn load_recent(&self, cx: &Context<Self>) {
        let Some(saved) = self.selected_connection() else {
            return;
        };
        // The scope's names, copied for the store's thread.
        let (id, name, database) = (saved.id, saved.name.clone(), saved.database.clone());
        let reading = cx.global::<Local>().ask(move |store| {
            store.history(
                Scope {
                    connection: &name,
                    database: &database,
                },
                None,
                RECENT,
            )
        });
        cx.spawn(async move |page, cx| {
            let Some(Ok(recent)) = reading.await else {
                return;
            };
            page.update(cx, |page, cx| {
                if page.selected == Some(id) {
                    page.card.recent = recent;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// A recent statement, pressed: its connection's window, with the
    /// statement in a new tab, unrun.
    fn pick_up_at(&self, index: usize, cx: &mut Context<Self>) {
        let (Some(saved), Some(entry)) = (self.selected_connection(), self.card.recent.get(index))
        else {
            return;
        };
        // The window keeps its own copies of the settings and the text.
        let (saved, sql) = (saved.clone(), entry.sql.clone());
        cx.defer(move |cx| windows::open_saved(saved, Some(sql), cx));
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
        .px(px(20.))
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

/// Everything kept about it, without opening the form.
fn details(saved: &SavedConnection, palette: &Palette) -> Div {
    let fact = |name: &'static str, value: String, mono: bool, quiet: bool| {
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
    };
    let password = match saved.password {
        PasswordFrom::System => "Kept on this Mac",
        PasswordFrom::Ask => "Asked each time, never kept",
    };
    let encryption = match saved.tls {
        TlsMode::Off => "Off",
        TlsMode::Require => "Required",
        TlsMode::Verify => "Required, and the server verified",
    };
    let tunnel = saved
        .route
        .as_ref()
        .map(|r| format!("{}@{}:{}", r.user, r.host, r.port));
    let server = saved
        .server_version
        .as_ref()
        .map(|v| format!("{} {v}", saved.engine.display_name()));
    let column = || div().flex_1().min_w_0().flex().flex_col().gap(px(S1));
    div()
        .flex()
        .gap(px(S6))
        .px(px(20.))
        .py(px(S4))
        .rounded(px(RADIUS_LARGE))
        .border_1()
        .border_color(rgb(palette.line))
        .child(
            column()
                .child(fact(
                    "Host",
                    format!("{}:{}", saved.host, saved.port),
                    true,
                    false,
                ))
                .child(fact("Database", saved.database.to_string(), true, false))
                .child(fact("User", saved.user.to_string(), true, false))
                .child(fact("Password", password.to_owned(), false, false)),
        )
        .child(
            column()
                .child(fact("Encryption", encryption.to_owned(), false, false))
                .child(match tunnel {
                    Some(tunnel) => fact("SSH tunnel", tunnel, true, false),
                    None => fact("SSH tunnel", "None".to_owned(), false, true),
                })
                .child(match server {
                    Some(server) => fact("Server", server, false, false),
                    None => fact("Server", "Not opened yet".to_owned(), false, true),
                }),
        )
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
        .gap(px(2.))
        .px(px(S3))
        .rounded(px(RADIUS_LARGE))
        .border_1()
        .border_color(rgb(if on { palette.accent } else { palette.line }))
        .when(on, |d| d.bg(rgb(palette.dock)))
}

/// Where `saved` goes, as a URL; never with a password.
fn url(saved: &SavedConnection) -> String {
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

/// One press of Connect with a password typed on the card: connects, and
/// only then keeps the password if asked to, and opens the window.
async fn attempt(
    saved: SavedConnection,
    target: Target,
    typed: Box<str>,
    remember: bool,
    page: WeakEntity<Connections>,
    cx: &mut AsyncApp,
) {
    let ready = cx.update(|cx| windows::prepared(target, cx));
    let target = ready.await;
    // A copy for each try: the typed password, the rest as kept.
    let credentials = || Credentials {
        password: Password::Given((*typed).into()),
        ..Credentials::of(&saved)
    };
    // The target goes to the IO thread; the check may need it again.
    let opening =
        cx.update(|cx| Connection::open(cx.global::<Io>(), target.clone(), credentials()));
    let Ok(connection) = opening.await else {
        let credentials = credentials();
        page.update(cx, |page, cx| page.card_failed(target, credentials, cx))
            .ok();
        return;
    };
    let saved = if remember {
        remembered(saved, typed, cx).await
    } else {
        saved
    };
    page.update(cx, |page, cx| {
        page.card.reset(cx);
        let opening = Opening::Open {
            saved,
            connection: Box::new(connection),
            new: false,
        };
        cx.defer(move |cx| {
            windows::open_work(opening, cx);
            windows::saved_changed(cx);
        });
        cx.notify();
    })
    .ok();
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
