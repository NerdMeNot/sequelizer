//! Sessions and locks (the `7a Activity` board and its `V_Act` variants):
//! five figures, each chain of waits with the session at its head and
//! what ending or cancelling it would do, then every session worth
//! showing. A login that can't see others' sessions is told what it
//! misses and what would show it; a session it may not signal says why
//! in place of the button.

use std::time::Duration;

use gpui::{
    AnyElement, Context, Div, IntoElement, ParentElement, SharedString, Styled, div, prelude::*,
    px, rgb,
};
use sequelizer_engine::admin::{
    Access, Activity, AreaKey, Chain, Level, Rights, Session, Signal, State,
};
use sequelizer_pg::admin::Signalled;

use super::{Action, AdminView, Got, Link, Page, Read};
use crate::shell::table::{code, fixed, grow, table_card, words};
use crate::theme::Palette;
use crate::theme::size::{CARD_HEAD, RADIUS, RADIUS_LARGE, S1, S2, S3, S4, S6};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind};
use crate::units;

/// The page's margin.
pub(super) const PAD: f32 = S6;

/// The most chains drawn as callouts; the rest are in the list.
const CHAINS: usize = 3;

/// A figure in the top card.
pub(super) struct Figure {
    pub(super) label: &'static str,
    pub(super) value: String,
    pub(super) note: String,
    pub(super) alarm: bool,
}

impl AdminView {
    /// What the header says under the page's name: connecting, signed
    /// in as, live or paused, and when the page was last read.
    fn status(&self) -> String {
        let read_at = match (self.page, &self.read, &self.upkeep, &self.settings) {
            (Page::Sessions, Read::Ready { at, .. }, _, _)
            | (Page::Overview | Page::Maintenance, _, Got::Ready(_, at), _)
            | (Page::Settings, _, _, Got::Ready(_, at)) => Some(*at),
            (Page::Health, ..) => match &self.health {
                Got::Ready(_, at) => Some(*at),
                Got::Nothing | Got::Failed(_) => None,
            },
            (Page::Roles, ..) => match &self.roles.got {
                Got::Ready(_, at) => Some(*at),
                Got::Nothing | Got::Failed(_) => None,
            },
            _ => None,
        };
        let at = read_at
            .and_then(|at| self.clock(at))
            .map_or_else(String::new, |t| format!(" · read {t}"));
        let read = read_at.is_some();
        match (&self.link, read, self.page) {
            (Link::Opening { .. }, _, _) => "Connecting…".to_owned(),
            (Link::SignIn, _, _) => "Not signed in".to_owned(),
            (Link::Failed(_), _, _) => "Not connected".to_owned(),
            (Link::Open { login, .. }, _, Page::Access) => format!(
                "Signed in as {login} · {}",
                if self.access.is_some() {
                    "read from the server's grants when Admin signed in"
                } else {
                    "reading its grants…"
                }
            ),
            (Link::Open { .. }, false, Page::Sessions) => "Reading the sessions…".to_owned(),
            (Link::Open { .. }, false, _) => "Reading…".to_owned(),
            (Link::Open { .. }, true, Page::Roles) => {
                format!("Read when this page opened, and after each change{at}")
            }
            (Link::Open { .. }, true, Page::Settings) => {
                format!("Read when this page opened{at}")
            }
            (Link::Open { .. }, true, Page::Maintenance) if self.running.is_none() => {
                format!("Read when this page opened, and after each job{at}")
            }
            (Link::Open { .. }, _, _) if self.paused => {
                format!("Paused: press Resume to read again{at}")
            }
            (Link::Open { .. }, _, _) if self.hovering => {
                format!("Paused while the pointer is on the list{at}")
            }
            (Link::Open { .. }, _, Page::Health) => {
                format!("Live, every 60 s while this tab is shown{at}")
            }
            (Link::Open { .. }, _, Page::Overview) => {
                format!("Live, every 10 s while this tab is shown{at}")
            }
            (Link::Open { .. }, _, _) => format!("Live, every 2 s while this tab is shown{at}"),
        }
    }

    pub(super) fn header(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let status = self.status();
        let sessions = matches!(self.page, Page::Sessions | Page::Overview | Page::Health);
        let live = self.connection().is_some() && self.wants_live();
        div()
            .flex_none()
            .px(px(PAD))
            .pt(px(S4))
            .pb(px(S2))
            .flex()
            .items_start()
            .gap(px(S4))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .body()
                            .text_color(rgb(palette.muted))
                            .truncate()
                            .child(format!(
                                "{} · {} · Admin",
                                self.place.label, self.place.target.database
                            )),
                    )
                    .child(div().headline().child(match self.page {
                        Page::Overview => "Overview",
                        Page::Health => "Health",
                        Page::Sessions => "Sessions and locks",
                        Page::Maintenance => "Maintenance",
                        Page::Settings => "Server settings",
                        Page::Roles => "Roles and access",
                        Page::Access => "This login's access",
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(S1))
                            .body()
                            .tabular()
                            .text_color(rgb(palette.muted))
                            .child(crate::ui::dot(
                                if live { palette.ok } else { palette.muted },
                                6.,
                            ))
                            // What the last action did takes the status's
                            // place, so nothing below moves.
                            .child(match self.said.clone() {
                                Some(said) => div()
                                    .truncate()
                                    .text_color(rgb(palette.ok))
                                    .debug_selector(|| "admin-said".to_owned())
                                    .child(format!("{said} {status}")),
                                None => div().truncate().child(status),
                            }),
                    ),
            )
            // Kept in place on every page, so the header never moves.
            .child(
                div().when(!sessions, Styled::invisible).child(
                    Button::new("admin-pause", if self.paused { "Resume" } else { "Pause" })
                        .kind(Kind::Quiet)
                        .small()
                        .render(palette)
                        .debug_selector(|| "admin-pause".to_owned())
                        .on_click(cx.listener(|view, _, _, cx| view.toggle_pause(cx))),
                ),
            )
    }

    pub(super) fn sessions_page(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        if self.connection().is_none() {
            return self.signed_in_card(palette, cx);
        }
        let (activity, at) = match &self.read {
            Read::Ready { activity, at } => (activity, at),
            Read::Failed(message) => {
                return note_card(
                    "The sessions couldn't be read",
                    message.to_string(),
                    palette.danger,
                    palette,
                );
            }
            Read::Nothing => return div().into_any_element(),
        };
        // How old the read is matters only once it stops being fresh.
        let stale = at.elapsed().is_ok_and(|age| age > Duration::from_secs(10));
        let chains = activity.chains();
        div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(figures_card(&figures(activity), palette))
            .children((!activity.sees_all).then(|| self.limited_card(palette, cx)))
            .children(
                chains
                    .iter()
                    .take(CHAINS)
                    .enumerate()
                    .map(|(index, chain)| self.chain_card(index, chain, activity, palette, cx)),
            )
            .children(
                (chains.is_empty() && activity.sees_all)
                    .then(|| calm_card(activity, stale, palette)),
            )
            .child(Self::list(activity, palette, cx))
            .into_any_element()
    }

    /// What a login that can't see others' sessions misses, what would
    /// show them, and the ways to more: its access, or another login.
    fn limited_card(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let login = self.login().unwrap_or("This login");
        let needs = self
            .access
            .as_ref()
            .and_then(|access| access.area(AreaKey::Sessions))
            .and_then(|area| area.needs.as_deref());
        div()
            .debug_selector(|| "admin-limited".to_owned())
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
            .child(
                div()
                    .body()
                    .semibold()
                    .child("Other logins' sessions are hidden from this login"),
            )
            .child(
                div()
                    .body()
                    .text_color(rgb(palette.muted))
                    .child(limited_words(login, needs)),
            )
            .child(
                div()
                    .flex()
                    .gap(px(S2))
                    .pt(px(S1))
                    .child(
                        Button::new("admin-see-access", "What this login can do")
                            .kind(Kind::Secondary)
                            .small()
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| view.show(Page::Access, cx))),
                    )
                    .children(self.reconnect_button("admin-limited-sibling", palette, cx))
                    .child(
                        Button::new("admin-limited-sign-in", "Sign Admin in as another login…")
                            .kind(Kind::Quiet)
                            .small()
                            .render(palette)
                            .on_click(
                                cx.listener(|view, _, window, cx| view.open_sign_in(window, cx)),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// A chain of waits: who is at its head, who waits, and what can be
    /// done about the head.
    fn chain_card(
        &self,
        index: usize,
        chain: &Chain,
        activity: &Activity,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let head = activity.session(chain.head);
        let waiters: Vec<i32> = chain.waiters.iter().map(|(pid, _)| *pid).collect();
        // Only those waiting on the head itself: what the call returns.
        let direct: Vec<i32> = chain
            .waiters
            .iter()
            .filter(|(_, depth)| *depth == 1)
            .map(|(pid, _)| *pid)
            .collect();
        let rows = chain.waiters.iter().map(|(pid, depth)| {
            let line = activity.session(*pid).map_or_else(String::new, waiter_line);
            div()
                .flex()
                .gap(px(S2))
                .pl(px(units::px_of(usize::try_from(*depth).unwrap_or(1)) * S4))
                .child(div().mono().text_color(rgb(palette.muted)).child("└"))
                .child(div().mono().semibold().child(pid.to_string()))
                .child(
                    div()
                        .body()
                        .truncate()
                        .text_color(rgb(palette.muted))
                        .child(line),
                )
        });
        let actions = head.map(|head| self.actions(&format!("chain-{index}"), head, palette, cx));
        let prevent = head
            .filter(|head| head.state.idle_in_transaction() && !head.user.is_empty())
            .map(|head| self.prevent(index, head, palette, cx));
        div()
            .debug_selector(move || format!("admin-chain-{index}"))
            .flex()
            .flex_col()
            .gap(px(S2))
            .p(px(S4))
            .rounded(px(RADIUS_LARGE))
            .bg(rgb(palette.work))
            .border_1()
            .border_color(rgb(palette.border))
            .border_l_4()
            .border_color(rgb(palette.danger))
            .child(
                div()
                    .title()
                    .semibold()
                    .child(chain_title(head, waiters.len())),
            )
            .child(
                div()
                    .mono()
                    .text_color(rgb(palette.muted))
                    .child(blocking_sql(&direct, chain.head)),
            )
            .child(
                div()
                    .flex()
                    .gap(px(S2))
                    .child(
                        div()
                            .mono()
                            .semibold()
                            .text_color(rgb(palette.danger))
                            .child(chain.head.to_string()),
                    )
                    .child(div().body().truncate().child(head.map_or_else(
                        || {
                            "not on this list: on another database, or hidden from this login"
                                .to_owned()
                        },
                        head_line,
                    ))),
            )
            .children(rows)
            .children(actions)
            .children(prevent)
            .into_any_element()
    }

    /// End and Cancel for `session`, or why this login may not.
    fn actions(&self, id: &str, session: &Session, palette: &Palette, cx: &Context<Self>) -> Div {
        let row = div().flex().items_center().gap(px(S2)).pt(px(S1));
        if !session.may_signal {
            return row.child(
                div()
                    .body()
                    .text_color(rgb(palette.muted))
                    .child(cannot_signal(self.access.as_ref(), session)),
            );
        }
        let pid = session.pid;
        let cancel = session.cancel_helps();
        row.child(
            Button::new(
                SharedString::from(format!("{id}-end")),
                format!("End session {pid}…"),
            )
            .kind(Kind::Primary)
            .small()
            .render(palette)
            .debug_selector({
                let id = format!("{id}-end");
                move || id
            })
            .on_click(cx.listener(move |view, _, window, cx| {
                view.ask(
                    Action::Signal {
                        pid,
                        signal: Signal::Terminate,
                    },
                    window,
                    cx,
                );
            })),
        )
        .child(
            Button::new(
                SharedString::from(format!("{id}-cancel")),
                "Cancel its query only",
            )
            .kind(Kind::Secondary)
            .small()
            .disabled(!cancel)
            .render(palette)
            .on_click(cx.listener(move |view, _, window, cx| {
                view.ask(
                    Action::Signal {
                        pid,
                        signal: Signal::Cancel,
                    },
                    window,
                    cx,
                );
            })),
        )
        .children((!cancel).then(|| {
            div()
                .caption()
                .text_color(rgb(palette.muted))
                .child("Cancel won't help: it is idle, with no running query to cancel.")
        }))
    }

    /// The way to keep it from happening again: a timeout for the head's
    /// login, or, for a login that may not set one, who could.
    fn prevent(&self, index: usize, head: &Session, palette: &Palette, cx: &Context<Self>) -> Div {
        let roles = self.access.as_ref().and_then(|a| a.area(AreaKey::Roles));
        let line = div()
            .flex()
            .items_center()
            .gap(px(S2))
            .pt(px(S2))
            .mt(px(S1))
            .border_t_1()
            .border_color(rgb(palette.line));
        let words = format!(
            "Prevent it: end {}'s transactions once they sit idle for a few minutes.",
            head.user
        );
        if let Some(timeout) = &head.idle_timeout {
            // Already prevented for new sessions: this one began before.
            return line.child(div().body().text_color(rgb(palette.muted)).child(format!(
                "{}'s new sessions already end transactions left idle for {}. If this one \
                 began before that was set, it keeps going until it reconnects or ends.",
                head.user,
                timeout_words(timeout)
            )));
        }
        match roles {
            Some(area) if area.level == Level::Full => {
                let login = head.user.clone();
                line.child(div().flex_1().min_w_0().body().child(words))
                    .child(
                        Button::new(
                            SharedString::from(format!("chain-{index}-prevent")),
                            "Set a timeout…",
                        )
                        .kind(Kind::Secondary)
                        .small()
                        .render(palette)
                        .on_click(cx.listener(
                            move |view, _, window, cx| {
                                view.ask(
                                    Action::Timeout {
                                        // The login's name, copied into the action.
                                        login: login.clone(),
                                        everyone: false,
                                        minutes: 5,
                                    },
                                    window,
                                    cx,
                                );
                            },
                        )),
                    )
            }
            Some(area) => line.child(div().body().text_color(rgb(palette.muted)).child(format!(
                        "{words} {} may not change another login's defaults{}",
                        self.login().unwrap_or("This login"),
                        area.needs
                            .as_deref()
                            .map_or_else(|| ".".to_owned(), |needs| format!(": {needs}"))
                    ))),
            None => line,
        }
    }

    /// Every session worth showing, as a table.
    fn list(activity: &Activity, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let cols = [
            fixed("pid", 64.),
            fixed("Application · login", 200.),
            fixed("State", 150.),
            fixed("For", 80.),
            fixed("Waiting on", 170.),
            grow("Query"),
            fixed("", 112.),
        ];
        let held: Vec<i32> = activity
            .sessions
            .iter()
            .flat_map(|session| session.blocked_by.iter().copied())
            .collect();
        let rows = activity
            .sessions
            .iter()
            .enumerate()
            .map(|(index, session)| {
                let ink = if held.contains(&session.pid) {
                    palette.danger
                } else {
                    palette.work_text
                };
                vec![
                    code(session.pid.to_string(), ink),
                    words(who(session), palette.work_text),
                    state_chip(session.state, palette),
                    code(
                        session
                            .transaction_for
                            .or(session.state_for)
                            .map_or_else(String::new, held_for),
                        palette.muted,
                    ),
                    words(waiting_words(session), palette.muted),
                    code(
                        session
                            .query
                            .as_deref()
                            .map_or_else(|| "hidden from this login".into(), one_line),
                        if session.query.is_some() {
                            palette.work_text
                        } else {
                            palette.muted
                        },
                    ),
                    Self::row_actions(index, session, palette, cx),
                ]
            })
            .collect();
        div()
            .id("admin-sessions")
            .on_hover(cx.listener(|view, hovered: &bool, _, cx| view.set_hovering(*hovered, cx)))
            .child(table_card(&cols, rows, Some(list_note(activity)), palette))
            .into_any_element()
    }

    /// A row's End and Cancel, quiet; nothing for a session this login
    /// may not signal (the chain above says why).
    fn row_actions(
        index: usize,
        session: &Session,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        if !session.may_signal {
            return div().into_any_element();
        }
        let pid = session.pid;
        div()
            .flex()
            .gap(px(S1))
            .child(
                Button::new(SharedString::from(format!("row-{index}-cancel")), "Cancel…")
                    .kind(Kind::Quiet)
                    .small()
                    .disabled(!session.cancel_helps())
                    .render(palette)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.ask(
                            Action::Signal {
                                pid,
                                signal: Signal::Cancel,
                            },
                            window,
                            cx,
                        );
                    })),
            )
            .child(
                Button::new(SharedString::from(format!("row-{index}-end")), "End…")
                    .kind(Kind::Quiet)
                    .small()
                    .render(palette)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.ask(
                            Action::Signal {
                                pid,
                                signal: Signal::Terminate,
                            },
                            window,
                            cx,
                        );
                    })),
            )
            .into_any_element()
    }
}

pub(super) fn figures_card(figures: &[Figure], palette: &Palette) -> AnyElement {
    let count = figures.len();
    crate::shell::table::card(palette)
        .flex()
        .children(figures.iter().enumerate().map(|(i, f)| {
            div()
                .flex_1()
                .min_w_0()
                .px(px(S4))
                .py(px(S3))
                .flex()
                .flex_col()
                .gap(px(2.))
                .when(i + 1 < count, |d| {
                    d.border_r_1().border_color(rgb(palette.border))
                })
                .child(
                    div()
                        .small()
                        .semibold()
                        .text_color(rgb(palette.muted))
                        .child(f.label),
                )
                .child(
                    div()
                        .headline()
                        .tabular()
                        .truncate()
                        .text_color(rgb(if f.alarm {
                            palette.danger
                        } else {
                            palette.work_text
                        }))
                        .child(f.value.clone()),
                )
                .child(
                    div()
                        .small()
                        .truncate()
                        .text_color(rgb(palette.muted))
                        .child(f.note.clone()),
                )
        }))
        .into_any_element()
}

/// A card that says one thing: a title and a sentence, marked in `ink`.
pub(super) fn note_card(
    title: &'static str,
    text: String,
    ink: u32,
    palette: &Palette,
) -> AnyElement {
    note_div(title, text, ink, palette).into_any_element()
}

/// A note with a way out under it, such as signing Admin in as a login
/// saved for this server.
pub(super) fn note_card_with(
    title: &'static str,
    text: String,
    ink: u32,
    action: Option<AnyElement>,
    palette: &Palette,
) -> AnyElement {
    note_div(title, text, ink, palette)
        .children(action.map(|action| div().flex().pt(px(S1)).child(action)))
        .into_any_element()
}

fn note_div(title: &'static str, text: String, ink: u32, palette: &Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(S1))
        .p(px(S4))
        .rounded(px(RADIUS_LARGE))
        .bg(rgb(palette.work))
        .border_1()
        .border_color(rgb(palette.border))
        .border_l_4()
        .border_color(rgb(ink))
        .child(div().body().semibold().child(title))
        .child(div().body().text_color(rgb(palette.muted)).child(text))
}

fn calm_card(activity: &Activity, stale: bool, palette: &Palette) -> AnyElement {
    let longest = activity
        .sessions
        .iter()
        .filter_map(|session| session.transaction_for.map(|d| (d, session)))
        .max_by_key(|(d, _)| *d);
    let text = match longest {
        Some((d, session)) => format!(
            "Longest transaction: {} ({}).{}",
            held_for(d),
            if session.application.is_empty() {
                "no application name"
            } else {
                &session.application
            },
            if stale {
                " Read over 10 s ago."
            } else {
                " Read just now."
            }
        ),
        None => "No transaction is open.".to_owned(),
    };
    div()
        .debug_selector(|| "admin-calm".to_owned())
        .h(px(CARD_HEAD + 28.))
        .px(px(S4))
        .flex()
        .items_center()
        .gap(px(S3))
        .rounded(px(RADIUS_LARGE))
        .bg(rgb(palette.work))
        .border_1()
        .border_color(rgb(palette.border))
        .child(
            div()
                .body()
                .semibold()
                .text_color(rgb(palette.ok))
                .child("✓ Nothing is waiting on a lock."),
        )
        .child(
            div()
                .body()
                .text_color(rgb(palette.muted))
                .truncate()
                .child(text),
        )
        .into_any_element()
}

fn state_chip(state: State, palette: &Palette) -> AnyElement {
    let ink = match state {
        State::Active => palette.ok,
        State::IdleInTransaction | State::Aborted => palette.danger,
        State::Idle | State::Other | State::Hidden => palette.muted,
    };
    div()
        .px(px(S2))
        .rounded(px(RADIUS))
        .bg(rgb(palette.chip))
        .small()
        .semibold()
        .text_color(rgb(ink))
        .truncate()
        .child(state.words())
        .into_any_element()
}

/// The five figures over the page.
fn figures(activity: &Activity) -> [Figure; 5] {
    let count = |keep: fn(&Session) -> bool| -> u64 {
        u64::try_from(activity.sessions.iter().filter(|s| keep(s)).count()).unwrap_or(u64::MAX)
    };
    let idle_tx = count(|s| s.state.idle_in_transaction());
    let longest_idle_tx = activity
        .sessions
        .iter()
        .filter(|s| s.state.idle_in_transaction())
        .filter_map(|s| s.state_for)
        .max();
    let oldest = activity
        .sessions
        .iter()
        .filter_map(|s| s.transaction_for)
        .max();
    let waiting = activity.waiting();
    let heads: Vec<i32> = activity.chains().iter().map(|chain| chain.head).collect();
    let hidden = !activity.sees_all;
    [
        Figure {
            label: "Sessions",
            value: format!("{} / {}", activity.total, activity.max),
            note: format!("{} idle here, not listed", activity.idle),
            alarm: activity.max > 0 && activity.total * 10 >= activity.max * 9,
        },
        Figure {
            label: "Active",
            value: if hidden {
                "?".to_owned()
            } else {
                count(|s| s.state == State::Active).to_string()
            },
            note: if hidden {
                "hidden from this login".to_owned()
            } else {
                "running a statement now".to_owned()
            },
            alarm: false,
        },
        Figure {
            label: "Idle in transaction",
            value: if hidden {
                "?".to_owned()
            } else {
                idle_tx.to_string()
            },
            note: match (hidden, longest_idle_tx) {
                (true, _) => "hidden from this login".to_owned(),
                (false, Some(d)) => format!("longest {}", held_for(d)),
                (false, None) => "none".to_owned(),
            },
            alarm: idle_tx > 0,
        },
        Figure {
            label: "Waiting on a lock",
            value: if hidden {
                "?".to_owned()
            } else {
                waiting.to_string()
            },
            note: match heads.as_slice() {
                _ if hidden => "can't be followed by this login".to_owned(),
                [] => "none".to_owned(),
                [head] => format!("all behind pid {head}"),
                heads => format!("behind {} sessions", heads.len()),
            },
            alarm: waiting > 0,
        },
        Figure {
            label: "Oldest transaction",
            value: if hidden {
                "?".to_owned()
            } else {
                oldest.map_or_else(|| "none".to_owned(), held_for)
            },
            note: "vacuum can't clean up after it".to_owned(),
            alarm: oldest.is_some_and(|d| d >= Duration::from_secs(300)),
        },
    ]
}

/// How long, the way the board says it: "0.04 s", "12 s", "6 m 12 s",
/// "2 h 5 m", "3 days".
pub(super) fn held_for(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0 => format!("{:.2} s", d.as_secs_f64()),
        1..60 => format!("{s} s"),
        60..3_600 => format!("{} m {} s", s / 60, s % 60),
        3_600..172_800 => format!("{} h {} m", s / 3_600, (s % 3_600) / 60),
        _ => format!("{} days", s / 86_400),
    }
}

/// A statement on one line, for a cell.
fn one_line(query: &str) -> SharedString {
    query
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .into()
}

fn who(session: &Session) -> String {
    match (session.application.is_empty(), session.user.is_empty()) {
        (false, false) => format!("{} · {}", session.application, session.user),
        (false, true) => session.application.to_string(),
        (true, false) => session.user.to_string(),
        (true, true) => "—".to_owned(),
    }
}

fn waiting_words(session: &Session) -> String {
    match (session.blocked_by.as_ref(), &session.waiting) {
        ([], None) => "—".to_owned(),
        ([], Some(what)) => what.to_string(),
        (pids, _) => format!(
            "a lock held by {}",
            pids.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn chain_title(head: Option<&Session>, waiters: usize) -> String {
    let n = units::count(
        u64::try_from(waiters).unwrap_or(u64::MAX),
        "session is",
        "sessions are",
    );
    match head.map(|head| head.state) {
        Some(State::IdleInTransaction | State::Aborted) => {
            format!("{n} waiting on one that is doing nothing")
        }
        Some(State::Active) => format!("{n} waiting on one that is still running"),
        _ => format!("{n} waiting on another session"),
    }
}

/// `pg_blocking_pids(5530, 5534) = {4121}`: where the chain comes from.
fn blocking_sql(waiters: &[i32], head: i32) -> String {
    format!(
        "pg_blocking_pids({}) = {{{head}}}",
        waiters
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    )
}

fn head_line(head: &Session) -> String {
    let mut parts = vec![who(head), head.state.words().to_owned()];
    if let Some(d) = head.state_for {
        parts.push(held_for(d));
    }
    if let Some(query) = &head.query {
        parts.push(format!("last statement: {}", one_line(query)));
    }
    parts.join(" · ")
}

fn waiter_line(session: &Session) -> String {
    let mut parts = vec![who(session)];
    if let Some(d) = session.state_for {
        parts.push(format!("waits {}", held_for(d)));
    }
    if let Some(query) = &session.query {
        parts.push(one_line(query).to_string());
    }
    parts.join(" · ")
}

fn list_note(activity: &Activity) -> String {
    let shown = activity.sessions.len();
    format!(
        "pg_stat_activity and pg_blocking_pids, every 2 s while shown · {shown} listed: those doing \
         something or holding others up{}; {} idle {} on this database not listed",
        if activity.more {
            " (the longest-running first; more were not read)"
        } else {
            ""
        },
        activity.idle,
        if activity.idle == 1 {
            "session"
        } else {
            "sessions"
        },
    )
}

/// What a login that can't see others' sessions misses, and what would
/// show them, in the driver's words.
pub(super) fn limited_words(login: &str, needs: Option<&str>) -> String {
    format!(
        "Signed in as {login}: other logins' sessions show without their query, state or wait, \
         so chains of waits can't be followed and the figures marked ? can't be counted. The \
         server hides them, not Sequelizer.{}",
        needs.map_or_else(String::new, |needs| format!(" A DBA can run {needs}"))
    )
}

/// Why this login may not signal `session`, in place of the buttons.
fn cannot_signal(access: Option<&Access>, session: &Session) -> String {
    if session.superuser {
        return format!(
            "{} is a superuser's session: only a superuser can end it.",
            session.pid
        );
    }
    let login = access.map_or("This login", |access| &*access.login);
    let needs = access
        .and_then(|access| access.area(AreaKey::EndSession))
        .and_then(|area| area.needs.as_deref());
    format!(
        "{login} can end only its own sessions.{}",
        needs.map_or_else(String::new, |needs| format!(
            " To end others', a DBA can run {needs}"
        ))
    )
}

/// Why the server will let this login do it.
pub(super) fn allowed_because(
    access: Option<&Access>,
    pid: i32,
    session: Option<&Session>,
) -> String {
    let Some(access) = access else {
        return "The server checks this login's rights when it runs.".to_owned();
    };
    let login = &access.login;
    match access.rights {
        Rights::Superuser => format!("Allowed because {}.", access.because),
        Rights::Others => format!(
            "Allowed because {} and {pid} is not a superuser's session.",
            access.because
        ),
        Rights::Own => match session.map(|s| &*s.user) {
            Some(user) if user != &**login => {
                format!("Allowed because {login} has the rights of {user}, whose session {pid} is.")
            }
            _ => format!("Allowed because {pid} is {login}'s own session."),
        },
    }
}

/// What the signal will do to `session`, and to those waiting on it.
pub(super) fn consequence(signal: Signal, session: Option<&Session>, waiting: usize) -> String {
    let client = session
        .map(|s| s.application.as_ref())
        .filter(|app| !app.is_empty())
        .unwrap_or("Its client");
    let waiters = units::count(
        u64::try_from(waiting).unwrap_or(u64::MAX),
        "session",
        "sessions",
    );
    match signal {
        Signal::Terminate => {
            let first = match session.map(|s| s.state) {
                Some(State::IdleInTransaction | State::Aborted) => {
                    let last =
                        session
                            .and_then(|s| s.query.as_deref())
                            .map_or_else(String::new, |q| {
                                format!(
                                    " (its last statement: {})",
                                    one_line(q.trim_end_matches([';', ' ', '\n']))
                                )
                            });
                    format!("Its open transaction rolls back, undoing what it changed{last}.")
                }
                Some(State::Active) => {
                    "Its running statement stops, and anything its transaction changed rolls back."
                        .to_owned()
                }
                _ => "The session closes.".to_owned(),
            };
            let then = if waiting > 0 {
                format!(" The {waiters} waiting on it continue at once.")
            } else {
                String::new()
            };
            format!(
                "{first}{then} {client} sees “terminating connection due to administrator \
                 command” and must reconnect."
            )
        }
        Signal::Cancel => {
            let then = if waiting > 0 {
                format!(
                    " The {waiters} waiting on it continue only if that statement held their \
                     lock: locks its transaction took earlier stay until it ends."
                )
            } else {
                String::new()
            };
            let who = if client == "Its client" {
                "its client"
            } else {
                client
            };
            format!(
                "Its running statement stops with “canceling statement due to user request”. \
                 The session stays connected; if it was in a transaction, {who} must roll it \
                 back.{then}"
            )
        }
    }
}

/// What the person is told once a signal was sent.
pub(super) fn done_words(pid: i32, signal: Signal, done: Signalled) -> String {
    match (done, signal) {
        (Signalled::Gone, _) => format!("Session {pid} had already ended."),
        (Signalled::Sent, Signal::Terminate) => format!("Session {pid} was ended."),
        (Signalled::Sent, Signal::Cancel) => format!("Session {pid}'s query was cancelled."),
    }
}

/// The server's refusal, with what would allow it.
/// A timeout as the server stores it ("5min", "30000ms", "90s"), in words:
/// "5 min", "30 s", "90 s". Anything else is shown as it is.
fn timeout_words(raw: &str) -> String {
    let split = raw.find(|c: char| !c.is_ascii_digit()).unwrap_or(raw.len());
    let (number, unit) = raw.split_at(split);
    let Ok(n) = number.parse::<u64>() else {
        return raw.to_owned();
    };
    let ms = match unit {
        "" | "ms" => n,
        "s" => n.saturating_mul(1000),
        "min" => n.saturating_mul(60_000),
        "h" => n.saturating_mul(3_600_000),
        _ => return raw.to_owned(),
    };
    match ms {
        ms if ms % 3_600_000 == 0 => format!("{} h", ms / 3_600_000),
        ms if ms % 60_000 == 0 => format!("{} min", ms / 60_000),
        ms if ms % 1000 == 0 => format!("{} s", ms / 1000),
        ms => format!("{ms} ms"),
    }
}

pub(super) fn refused_words(error: &str, needs: Option<&str>) -> String {
    format!(
        "The server refused: {error}.{}",
        needs.map_or_else(String::new, |needs| format!(
            " To allow it, a DBA can run {needs}"
        ))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stored_timeout_reads_in_words() {
        assert_eq!(timeout_words("5min"), "5 min");
        assert_eq!(timeout_words("30000ms"), "30 s");
        assert_eq!(timeout_words("90s"), "90 s");
        assert_eq!(timeout_words("120s"), "2 min");
        assert_eq!(timeout_words("1500"), "1500 ms");
        assert_eq!(timeout_words("2h"), "2 h");
        assert_eq!(timeout_words("5 weeks"), "5 weeks");
        assert_eq!(timeout_words(""), "");
    }

    fn session(pid: i32, state: State, blocked_by: &[i32]) -> Session {
        Session {
            pid,
            user: "app".into(),
            application: "admin_dashboard".into(),
            client: None,
            state,
            transaction_for: Some(Duration::from_secs(372)),
            state_for: Some(Duration::from_secs(372)),
            waiting: None,
            blocked_by: blocked_by.into(),
            query: Some("UPDATE orders\n  SET status = 'on_hold' WHERE id = 48117703".into()),
            may_signal: true,
            superuser: false,
            idle_timeout: None,
        }
    }

    fn blocked() -> Activity {
        Activity {
            sessions: vec![
                session(4121, State::IdleInTransaction, &[]),
                session(5530, State::Active, &[4121]),
                session(5534, State::Active, &[4121]),
                session(5541, State::Active, &[4121]),
            ],
            idle: 34,
            total: 42,
            max: 200,
            sees_all: true,
            more: false,
        }
    }

    fn access(login: &str, rights: Rights) -> Access {
        Access {
            login: login.into(),
            rights,
            because: format!("{login} has the rights of pg_signal_backend").into(),
            areas: vec![sequelizer_engine::admin::Area {
                key: AreaKey::EndSession,
                level: Level::Partly,
                sees: "".into(),
                needs: Some(format!("GRANT pg_signal_backend TO \"{login}\";").into()),
            }],
        }
    }

    #[test]
    fn the_figures_say_who_holds_everyone_up() {
        let f = figures(&blocked());
        assert_eq!(f[0].value, "42 / 200");
        assert_eq!(f[2].value, "1");
        assert_eq!(f[2].note, "longest 6 m 12 s");
        assert!(f[2].alarm);
        assert_eq!(f[3].value, "3");
        assert_eq!(f[3].note, "all behind pid 4121");
        assert_eq!(f[4].value, "6 m 12 s");
    }

    #[test]
    fn a_login_without_stats_is_shown_question_marks_not_zeros() {
        let activity = Activity {
            sees_all: false,
            ..blocked()
        };
        let f = figures(&activity);
        assert_eq!(f[1].value, "?");
        assert_eq!(f[2].value, "?");
        assert_eq!(f[4].value, "?");
        assert_eq!(f[3].note, "can't be followed by this login");
        assert!(
            limited_words("srini_ro", Some("GRANT pg_monitor TO srini_ro;"))
                .ends_with("A DBA can run GRANT pg_monitor TO srini_ro;")
        );
        assert!(limited_words("srini_ro", None).ends_with("not Sequelizer."));
    }

    #[test]
    fn a_chain_is_worded_from_its_head() {
        let activity = blocked();
        let head = activity.session(4121);
        assert_eq!(
            chain_title(head, 3),
            "3 sessions are waiting on one that is doing nothing"
        );
        assert_eq!(
            blocking_sql(&[5530, 5534, 5541], 4121),
            "pg_blocking_pids(5530, 5534, 5541) = {4121}"
        );
        assert_eq!(
            head_line(head.unwrap()),
            "admin_dashboard · app · idle in transaction · 6 m 12 s · last statement: UPDATE \
             orders SET status = 'on_hold' WHERE id = 48117703"
        );
    }

    #[test]
    fn ending_says_what_rolls_back_and_who_continues() {
        let activity = blocked();
        let words = consequence(Signal::Terminate, activity.session(4121), 3);
        assert!(words.starts_with("Its open transaction rolls back, undoing what it changed"));
        assert!(words.contains("The 3 sessions waiting on it continue at once."));
        assert!(words.contains("admin_dashboard sees “terminating connection"));
        let rw = access("srini_rw", Rights::Others);
        assert_eq!(
            allowed_because(Some(&rw), 4121, activity.session(4121)),
            "Allowed because srini_rw has the rights of pg_signal_backend and 4121 is not a \
             superuser's session."
        );
        let own = access("app", Rights::Own);
        assert_eq!(
            allowed_because(Some(&own), 4121, activity.session(4121)),
            "Allowed because 4121 is app's own session."
        );
        assert_eq!(
            allowed_because(None, 4121, None),
            "The server checks this login's rights when it runs."
        );
    }

    #[test]
    fn a_session_this_login_may_not_signal_says_why() {
        let ro = access("srini_ro", Rights::Own);
        let mut other = session(4121, State::IdleInTransaction, &[]);
        other.may_signal = false;
        assert_eq!(
            cannot_signal(Some(&ro), &other),
            "srini_ro can end only its own sessions. To end others', a DBA can run GRANT \
             pg_signal_backend TO \"srini_ro\";"
        );
        assert_eq!(
            cannot_signal(None, &other),
            "This login can end only its own sessions."
        );
        assert_eq!(
            refused_words("permission denied", None),
            "The server refused: permission denied."
        );
        other.superuser = true;
        assert_eq!(
            cannot_signal(Some(&ro), &other),
            "4121 is a superuser's session: only a superuser can end it."
        );
    }

    #[test]
    fn spans_read_the_way_the_board_writes_them() {
        assert_eq!(held_for(Duration::from_millis(40)), "0.04 s");
        assert_eq!(held_for(Duration::from_secs(12)), "12 s");
        assert_eq!(held_for(Duration::from_mins(125)), "2 h 5 m");
        assert_eq!(held_for(Duration::from_hours(72)), "3 days");
        assert_eq!(
            done_words(4121, Signal::Terminate, Signalled::Gone),
            "Session 4121 had already ended."
        );
    }
}
