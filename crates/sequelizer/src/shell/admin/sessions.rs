//! Sessions and locks (the `7a Activity` board and its `V_Act` variants):
//! five figures, each chain of waits with the session at its head and
//! what ending or cancelling it would do, then every session worth
//! showing. A login that can't see others' sessions is told what it
//! misses and what would show it; a session it may not signal says why
//! in place of the button.

use std::time::Duration;

use gpui::{
    AnyElement, Context, Div, IntoElement, ParentElement, SharedString, Styled, div, prelude::*,
    px, rgb, rgba,
};
use sequelizer_engine::admin::{Activity, Chain, Rights, Session, Signal, State};
use sequelizer_pg::admin::Signalled;

use super::{AdminView, Confirm, Link, Read, Step};
use crate::shell::table::{code, fixed, grow, table_card, words};
use crate::theme::Palette;
use crate::theme::size::{CARD_HEAD, RADIUS, RADIUS_LARGE, S1, S2, S3, S4, S6};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, popover_shadow};
use crate::units;

/// The page's margin.
pub(super) const PAD: f32 = S6;

/// The most chains drawn as callouts; the rest are in the list.
const CHAINS: usize = 3;

/// A figure in the top card.
struct Figure {
    label: &'static str,
    value: String,
    note: String,
    alarm: bool,
}

impl AdminView {
    pub(super) fn header(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let status = match (&self.link, &self.read) {
            (Link::Opening { .. }, _) => "Connecting…".to_owned(),
            (Link::Failed(message), _) => message.to_string(),
            (Link::Open(_), Read::Nothing) => "Reading the sessions…".to_owned(),
            (Link::Open(_), _) if self.paused => "Paused: press Resume to read again".to_owned(),
            (Link::Open(_), _) if self.hovering => {
                "Live, every 2 s · paused while the pointer is on the list".to_owned()
            }
            (Link::Open(_), _) => "Live, every 2 s while this tab is shown".to_owned(),
        };
        let live = matches!(self.link, Link::Open(_)) && !self.paused && !self.hovering;
        div()
            .flex_none()
            .px(px(PAD))
            .pt(px(S4))
            .pb(px(S3))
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
                            .child(format!("{} · {} · Admin", self.label, self.database)),
                    )
                    .child(div().headline().child("Sessions and locks"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(S1))
                            .body()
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
            .child(
                Button::new("admin-pause", if self.paused { "Resume" } else { "Pause" })
                    .kind(Kind::Quiet)
                    .small()
                    .render(palette)
                    .debug_selector(|| "admin-pause".to_owned())
                    .on_click(cx.listener(|view, _, _, cx| view.toggle_pause(cx))),
            )
    }

    pub(super) fn page(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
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
            .children((!activity.sees_all).then(|| limited_card(activity, palette)))
            .children(
                chains
                    .iter()
                    .take(CHAINS)
                    .enumerate()
                    .map(|(index, chain)| Self::chain_card(index, chain, activity, palette, cx)),
            )
            .children(
                (chains.is_empty() && activity.sees_all)
                    .then(|| calm_card(activity, stale, palette)),
            )
            .child(Self::list(activity, palette, cx))
            .into_any_element()
    }

    /// A chain of waits: who is at its head, who waits, and what can be
    /// done about the head.
    fn chain_card(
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
        let actions =
            head.map(|head| Self::actions(&format!("chain-{index}"), head, activity, palette, cx));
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
            .into_any_element()
    }

    /// End and Cancel for `session`, or why this login may not.
    fn actions(
        id: &str,
        session: &Session,
        activity: &Activity,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let row = div().flex().items_center().gap(px(S2)).pt(px(S1));
        if !session.may_signal {
            return row.child(
                div()
                    .body()
                    .text_color(rgb(palette.muted))
                    .child(cannot_signal(activity, session)),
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
                view.ask(pid, Signal::Terminate, window, cx);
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
                view.ask(pid, Signal::Cancel, window, cx);
            })),
        )
        .children((!cancel).then(|| {
            div()
                .caption()
                .text_color(rgb(palette.muted))
                .child("Cancel won't help: it is idle, with no running query to cancel.")
        }))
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
                        view.ask(pid, Signal::Cancel, window, cx);
                    })),
            )
            .child(
                Button::new(SharedString::from(format!("row-{index}-end")), "End…")
                    .kind(Kind::Quiet)
                    .small()
                    .render(palette)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.ask(pid, Signal::Terminate, window, cx);
                    })),
            )
            .into_any_element()
    }

    /// The confirmation over the page: the SQL, what it will do, why this
    /// login may, and on production the database's name to type.
    pub(super) fn confirm_view(
        &self,
        confirm: &Confirm,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Read::Ready { activity, .. } = &self.read else {
            return div().into_any_element();
        };
        let session = activity.session(confirm.pid);
        let waiting = activity
            .chains()
            .iter()
            .find(|chain| chain.head == confirm.pid)
            .map_or(0, |chain| chain.waiters.len());
        let title = format!(
            "{} {}{}?",
            match confirm.signal {
                Signal::Terminate => "End session",
                Signal::Cancel => "Cancel the query of session",
            },
            confirm.pid,
            if self.production {
                " on production"
            } else {
                ""
            }
        );
        let may = self.may_run(confirm, cx);
        let card = div()
            .id("admin-confirm")
            .track_focus(&confirm.focus)
            .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    view.close_confirm(window, cx);
                }
            }))
            .w(px(600.))
            .max_w_full()
            .flex()
            .flex_col()
            .gap(px(S3))
            .p(px(S6))
            .rounded(px(RADIUS_LARGE))
            .bg(rgb(palette.work))
            .border_1()
            .border_color(rgb(palette.border))
            .when(self.production, |d| {
                d.border_t_4().border_color(rgb(palette.production))
            })
            .shadow(popover_shadow(palette))
            .child(div().title().semibold().child(title))
            .child(what_it_does(confirm, session, waiting, activity, palette))
            .children(match &confirm.state {
                Step::Failed(message) => Some(
                    div()
                        .body()
                        .text_color(rgb(palette.danger))
                        .debug_selector(|| "admin-confirm-error".to_owned())
                        .child(message.to_string()),
                ),
                Step::Ready | Step::Running => None,
            })
            .children(confirm.typed.as_ref().map(|field| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(
                        div()
                            .caption()
                            .text_color(rgb(palette.muted))
                            .child("Type the database's name to confirm"),
                    )
                    // Entity handles are cheap references.
                    .child(field.clone())
            }))
            .child(Self::confirm_buttons(confirm, may, palette, cx));
        div()
            .id("admin-scrim")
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

    fn confirm_buttons(confirm: &Confirm, may: bool, palette: &Palette, cx: &Context<Self>) -> Div {
        let running = confirm.state == Step::Running;
        let label = match (confirm.signal, running) {
            (Signal::Terminate, false) => format!("End session {}", confirm.pid),
            (Signal::Cancel, false) => "Cancel the query".to_owned(),
            (_, true) => "Sending…".to_owned(),
        };
        div()
            .flex()
            .justify_end()
            .gap(px(S2))
            .child(
                Button::new("admin-keep", "Keep it")
                    .kind(Kind::Secondary)
                    .keys("esc")
                    .render(palette)
                    .debug_selector(|| "admin-keep".to_owned())
                    .on_click(cx.listener(|view, _, window, cx| view.close_confirm(window, cx))),
            )
            .child(
                Button::new("admin-run", label)
                    .kind(Kind::Primary)
                    .disabled(!may)
                    .render(palette)
                    .debug_selector(|| "admin-run".to_owned())
                    .on_click(cx.listener(|view, _, _, cx| view.run_signal(cx))),
            )
    }
}

/// The confirmation's body: the exact SQL, what it will do, and why this
/// login may.
fn what_it_does(
    confirm: &Confirm,
    session: Option<&Session>,
    waiting: usize,
    activity: &Activity,
    palette: &Palette,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(S3))
        .child(
            div()
                .p(px(S3))
                .rounded(px(RADIUS))
                .bg(rgb(palette.stripe))
                .mono()
                .child(confirm.sql.clone()),
        )
        .child(
            div()
                .body()
                .child(consequence(confirm.signal, session, waiting)),
        )
        .child(
            div()
                .caption()
                .text_color(rgb(palette.muted))
                .child(format!(
                    "{} Kept in this Mac's audit log.",
                    allowed_because(activity, confirm.pid)
                )),
        )
}

fn figures_card(figures: &[Figure; 5], palette: &Palette) -> AnyElement {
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
fn note_card(title: &'static str, text: String, ink: u32, palette: &Palette) -> AnyElement {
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
        .into_any_element()
}

fn limited_card(activity: &Activity, palette: &Palette) -> AnyElement {
    note_card(
        "Other logins' sessions are hidden from this login",
        limited_words(&activity.login),
        palette.warning,
        palette,
    )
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
fn held_for(d: Duration) -> String {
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

/// What a login without `pg_read_all_stats` misses, and the grant that
/// shows it.
pub(super) fn limited_words(login: &str) -> String {
    format!(
        "Signed in as {login} without pg_read_all_stats: other logins' sessions show without \
         their query, state or wait, and chains of waits can't be followed. PostgreSQL does this, \
         not Sequelizer. A DBA can run GRANT pg_monitor TO {login};"
    )
}

/// Why this login may not signal `session`, in place of the buttons.
fn cannot_signal(activity: &Activity, session: &Session) -> String {
    if session.superuser {
        format!(
            "{} is a superuser's session: only a superuser can end it.",
            session.pid
        )
    } else {
        format!(
            "{} can end only its own sessions. To end others', a DBA can run \
             GRANT pg_signal_backend TO {};",
            activity.login, activity.login
        )
    }
}

/// Why the server will let this login do it.
fn allowed_because(activity: &Activity, pid: i32) -> String {
    match activity.rights {
        Rights::Superuser => format!("Allowed because {} is a superuser.", activity.login),
        Rights::Others => format!(
            "Allowed because {} is a member of pg_signal_backend and {pid} is not a superuser's \
             session.",
            activity.login
        ),
        Rights::Own => format!("Allowed because {pid} is {}'s own session.", activity.login),
    }
}

/// What the signal will do to `session`, and to those waiting on it.
fn consequence(signal: Signal, session: Option<&Session>, waiting: usize) -> String {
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
pub(super) fn refused_words(login: &str, error: &str) -> String {
    format!(
        "The server refused: {error}. Ending another login's session needs pg_signal_backend \
         (a DBA can run GRANT pg_signal_backend TO {login};), and a superuser's needs a superuser."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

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
            login: "srini_rw".into(),
            rights: Rights::Others,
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
        assert!(limited_words("srini_ro").contains("GRANT pg_monitor TO srini_ro;"));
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
        assert_eq!(
            allowed_because(&activity, 4121),
            "Allowed because srini_rw is a member of pg_signal_backend and 4121 is not a \
             superuser's session."
        );
    }

    #[test]
    fn a_session_this_login_may_not_signal_says_why() {
        let activity = Activity {
            rights: Rights::Own,
            login: "srini_ro".into(),
            ..blocked()
        };
        let mut other = session(4121, State::IdleInTransaction, &[]);
        other.may_signal = false;
        assert!(cannot_signal(&activity, &other).contains("GRANT pg_signal_backend TO srini_ro;"));
        other.superuser = true;
        assert_eq!(
            cannot_signal(&activity, &other),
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
