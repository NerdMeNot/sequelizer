//! Now: four figures, whoever holds others up, and what runs.

use std::time::Duration;

use gpui::{
    AnyElement, Context, Div, IntoElement, ParentElement, SharedString, Styled, div, prelude::*,
    px, rgb, rgba,
};
use sequelizer_engine::admin::{Chain, Session, State};
use sequelizer_engine::monitor::{Now, Which};

use super::{Monitor, MonitorEvent, has_open, one_line};
use crate::assets::Icon;
use crate::shell::flat::{card, nothing};
use crate::shell::optimise::page::page;
use crate::theme::Palette;
use crate::theme::size::{ICON, S1, S2, S3, S4, S6};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, icon};
use crate::units::{count, going_on};

/// A transaction open this long is worth a second look.
const LONG: Duration = Duration::from_mins(5);
/// The waits, their waiters and the running statements listed here: the
/// rest are in Sessions.
const WAITS: usize = 3;
const WAITERS: usize = 6;
const RUNNING: usize = 8;
const ROW: f32 = 36.;
const PID: f32 = 48.;
const WHO: f32 = 124.;

/// A figure on a card of its own: what it is, the figure, and of what.
pub(super) fn figure_card(
    name: impl Into<SharedString>,
    figure: impl Into<SharedString>,
    of: impl Into<SharedString>,
    ink: u32,
    palette: &Palette,
) -> Div {
    card(palette)
        .flex_1()
        .min_w_0()
        .px(px(S4))
        .py(px(S3))
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .small()
                .truncate()
                .text_color(rgb(palette.muted))
                .child(name.into()),
        )
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(px(S2))
                .child(
                    div()
                        .flex_none()
                        .headline()
                        .tabular()
                        .text_color(rgb(ink))
                        .child(figure.into()),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .small()
                        .text_color(rgb(palette.muted))
                        .child(of.into()),
                ),
        )
}

/// How the server's work would shrink, in words: "two thirds less".
fn less(share: f64) -> &'static str {
    match share {
        s if s >= 0.85 => "nine tenths less",
        s if s >= 0.7 => "three quarters less",
        s if s >= 0.58 => "two thirds less",
        s if s >= 0.42 => "half the",
        s if s >= 0.29 => "a third less",
        s if s >= 0.18 => "a quarter less",
        s if s >= 0.07 => "a tenth less",
        _ => "a little less",
    }
}

/// A share of a hundred: "99.1%", and never "100.0%".
fn percent(share: f64) -> String {
    if share >= 99.95 {
        "100%".to_owned()
    } else {
        format!("{share:.1}%")
    }
}

/// What the head of a wait does, in the middle of a sentence.
fn head_doing(session: &Session) -> String {
    let for_ = |long: Option<Duration>| {
        long.map_or_else(String::new, |long| format!(" for {}", going_on(long)))
    };
    let long = for_(session.doing_for());
    match session.state {
        State::IdleInTransaction => format!("idle in a transaction{long}. It last ran:"),
        State::Aborted => format!("idle in a failed transaction{long}. It last ran:"),
        State::Hidden => "which this login may not look into".to_owned(),
        _ => format!("running{long}:"),
    }
}

/// `3 sessions are waiting on one that is doing nothing`.
fn wait_title(waiting: usize, head: Option<&Session>) -> String {
    let who = if waiting == 1 {
        "1 session is".to_owned()
    } else {
        format!("{waiting} sessions are")
    };
    let on = match head.map(|head| head.state) {
        Some(state) if state.idle_in_transaction() => "one that is doing nothing",
        Some(State::Hidden) => "one of another login",
        Some(_) => "one that is still running",
        None => "one on another database",
    };
    format!("{who} waiting on {on}")
}

/// Who waits in `chain`, one behind another a step further in.
fn waiters(now: &Now, chain: &Chain, palette: &Palette) -> impl Iterator<Item = Div> {
    chain.waiters.iter().take(WAITERS).map(|(pid, depth)| {
        let session = now.activity.session(*pid);
        let said = session.map_or_else(String::new, |s| {
            s.state_for.map_or_else(
                || s.who().to_owned(),
                |long| format!("{}, waiting {}", s.who(), going_on(long)),
            )
        });
        let step = f32::from(u8::try_from(*depth).unwrap_or(u8::MAX).min(6));
        div()
            .pl(px(step * (S4 + S1)))
            .flex()
            .items_baseline()
            .gap(px(S2 + 2.))
            .child(div().mono().tabular().child(pid.to_string()))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(palette.muted))
                    .child(said),
            )
    })
}

impl Monitor {
    pub(super) fn now_page(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let Some(now) = self.now() else {
            let body = Vec::new();
            return page("monitor", "Now", self.how_new(), Vec::new(), body, palette)
                .into_any_element();
        };
        let limited = !now.activity.sees_all;
        let said = if limited {
            format!("As far as {} can see. {}", now.login, self.how_new())
        } else {
            self.how_new()
        };
        let mut buttons = Vec::with_capacity(3);
        if limited {
            buttons.push(
                Button::new("monitor-limits", "What it can\u{2019}t see")
                    .icon(Icon::View)
                    .render(palette)
                    .debug_selector(|| "monitor-limits".to_owned())
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.explaining = true;
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        buttons.push(self.pause_button(palette, cx));
        if self.ai_on(cx) {
            let asked = about(now);
            buttons.push(
                Button::new("monitor-ask", "Ask about it")
                    .icon(Icon::Chat)
                    .render(palette)
                    .debug_selector(|| "monitor-ask".to_owned())
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(MonitorEvent::Ask(asked.clone())); // may be pressed again
                    }))
                    .into_any_element(),
            );
        }
        let mut body = vec![Self::figures(now, palette).into_any_element()];
        let stuck = now.stuck();
        for chain in stuck.iter().take(WAITS) {
            body.push(self.wait(now, chain, palette, cx).into_any_element());
        }
        if stuck.is_empty() {
            body.extend(self.over(now, palette).map(IntoElement::into_any_element));
        }
        body.extend(self.running(now, palette, cx));
        body.extend(self.slow(palette, cx).map(IntoElement::into_any_element));
        page("monitor", "Now", said, buttons, body, palette).into_any_element()
    }

    fn figures(now: &Now, palette: &Palette) -> Div {
        let activity = &now.activity;
        let ink = palette.work_text;
        let connections = figure_card(
            "Connections",
            activity.total.to_string(),
            format!("of {}", activity.max),
            // Nine tenths full: new ones are about to be refused.
            if activity.total * 10 >= activity.max * 9 {
                palette.danger
            } else {
                ink
            },
            palette,
        );
        let waits = activity.waiting();
        let waiting = figure_card(
            "Waiting on a lock",
            waits.to_string(),
            if waits == 1 { "session" } else { "sessions" },
            if now.stuck().is_empty() {
                ink
            } else {
                palette.danger
            },
            palette,
        );
        let memory = figure_card(
            "From memory",
            now.from_memory
                .map_or_else(|| "None yet".to_owned(), percent),
            "of reads",
            ink,
            palette,
        );
        let row = div()
            .flex_none()
            .flex()
            .gap(px(S3))
            .child(connections)
            .child(waiting);
        if !activity.sees_all {
            let own = activity
                .sessions
                .iter()
                .filter(|s| *s.user == *now.login && s.state == State::Active)
                .filter_map(|s| s.state_for)
                .max();
            return row.child(memory).child(figure_card(
                "Your longest query",
                own.map_or_else(|| "None".to_owned(), going_on),
                if own.is_none() { "running" } else { "" },
                ink,
                palette,
            ));
        }
        let longest = now.longest();
        row.child(figure_card(
            "Longest open",
            longest.map_or_else(|| "None".to_owned(), |(_, long)| going_on(long)),
            longest.map_or_else(
                || "no transaction is".to_owned(),
                |(session, _)| format!("session {}", session.pid),
            ),
            if longest.is_some_and(|(_, long)| long >= LONG) {
                palette.warning
            } else {
                ink
            },
            palette,
        ))
        .child(memory)
    }

    /// Whoever others wait on, everyone behind it, and the way out.
    fn wait(&self, now: &Now, chain: &Chain, palette: &Palette, cx: &Context<Self>) -> Div {
        let pid = chain.head;
        let head = now.activity.session(pid);
        let who = head.map_or_else(
            || "not in this database\u{2019}s list".to_owned(),
            |s| {
                let you = if s.ours { " (you)" } else { "" };
                format!("{}{you}, {}", s.who(), head_doing(s))
            },
        );
        let ran = head
            .filter(|head| head.state != State::Hidden)
            .and_then(|head| head.query.as_deref())
            .map(one_line);
        let more = chain.waiters.len().saturating_sub(WAITERS);
        let ask = self.ai_on(cx).then(|| {
            let asked = why(now, chain);
            Button::new(("monitor-why", pid.unsigned_abs()), "Ask why it is stuck")
                .kind(Kind::Quiet)
                .icon(Icon::Chat)
                .render(palette)
                .debug_selector(|| "monitor-why".to_owned())
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(MonitorEvent::Ask(asked.clone())); // may be pressed again
                }))
        });
        card(palette)
            .debug_selector(|| "monitor-wait".to_owned())
            .border_color(rgba(palette.danger << 8 | 0x60))
            .p(px(S4))
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(
                div()
                    .semibold()
                    .child(wait_title(chain.waiters.len(), head)),
            )
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(S2 + 2.))
                    .child(div().mono().tabular().child(pid.to_string()))
                    .child(div().flex_none().child(who))
                    .children(ran.map(|ran| div().min_w_0().truncate().mono().child(ran))),
            )
            .children(waiters(now, chain, palette))
            .children((more > 0).then(|| {
                div()
                    .pl(px(S4 + S1))
                    .text_color(rgb(palette.muted))
                    .child(format!("and {more} more"))
            }))
            .child(
                div()
                    .pt(px(S1))
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(
                        Button::new(
                            ("monitor-end", pid.unsigned_abs()),
                            format!("Open the SQL to end {pid}"),
                        )
                        .icon(Icon::Code)
                        .render(palette)
                        .debug_selector(|| "monitor-end".to_owned())
                        .on_click(cx.listener(move |view, _, _, cx| view.end(pid, cx))),
                    )
                    .children(ask)
                    .child(div().flex_1())
                    .when(head.is_none_or(has_open), |d| {
                        d.child(
                            div()
                                .small()
                                .text_color(rgb(palette.muted))
                                .child("Ending it undoes its open change"),
                        )
                    }),
            )
    }

    /// That the wait there was is over, for a while.
    fn over(&self, now: &Now, palette: &Palette) -> Option<Div> {
        let over = self.over.as_ref()?;
        let how = if over.gone { "ended" } else { "let go" };
        let when = match (now.at - over.at) / 60 {
            0 => "just now".to_owned(),
            1 => "a minute ago".to_owned(),
            n => format!("{n} minutes ago"),
        };
        Some(
            card(palette)
                .debug_selector(|| "monitor-over".to_owned())
                .px(px(S4))
                .py(px(S3))
                .flex()
                .items_center()
                .gap(px(S2))
                .child(icon(Icon::Check, ICON, palette.ok))
                .child(format!(
                    "Nothing is waiting. Session {} {how} {when}.",
                    over.pid
                )),
        )
    }

    /// What runs, the longest first; for a login that sees only its own,
    /// who is connected.
    fn running(&self, now: &Now, palette: &Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let limited = !now.activity.sees_all;
        let (title, mut listed) = if limited {
            let all = now.activity.sessions.iter().filter(|s| !s.ours);
            ("Sessions", all.collect::<Vec<_>>())
        } else {
            let running = now.listed(Which::Running).into_iter().filter(|s| !s.ours);
            ("Running now", running.collect())
        };
        if limited {
            // Its own first: the rest is only that they are there.
            listed.sort_by_key(|s| (s.state == State::Hidden, s.pid));
        }
        if listed.is_empty() {
            return self.over.is_none().then(|| {
                nothing(
                    "Nothing is running".to_owned(),
                    "Nobody waits, and no statement is under way at this moment.",
                    palette,
                )
            });
        }
        let more = listed.len().saturating_sub(RUNNING);
        let rows = listed.into_iter().take(RUNNING).map(|session| {
            let pid = session.pid;
            let hidden = session.state == State::Hidden;
            let ran = if hidden {
                "Only its own login may see this".to_owned()
            } else {
                session.query.as_deref().map_or_else(String::new, one_line)
            };
            let long = session.doing_for().map_or_else(String::new, going_on);
            div()
                .id(("running", pid.unsigned_abs()))
                .h(px(ROW))
                .px(px(S4))
                .flex()
                .items_center()
                .border_t_1()
                .border_color(rgb(palette.line))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(palette.stripe)))
                .child(div().w(px(PID)).flex_none().mono().child(pid.to_string()))
                .child(
                    div()
                        .w(px(WHO))
                        .flex_none()
                        .truncate()
                        .child(SharedString::new(session.who())),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .map(|d| {
                            if hidden {
                                d.small().text_color(rgb(palette.muted))
                            } else {
                                d.mono()
                            }
                        })
                        .child(ran),
                )
                .child(
                    div()
                        .pl(px(S3))
                        .flex_none()
                        .small()
                        .tabular()
                        .text_color(rgb(palette.muted))
                        .child(long),
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.which = Which::All;
                    view.picked = Some(pid);
                    view.show(super::Page::Sessions, cx);
                }))
        });
        let head = div()
            .px(px(S4))
            .py(px(S2 + S1))
            .flex()
            .items_center()
            .child(div().flex_1().semibold().child(title))
            .children((more > 0).then(|| {
                div()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(format!("and {more} more in Sessions"))
            }));
        let list = card(palette)
            .debug_selector(|| "monitor-running".to_owned())
            .child(head)
            .children(rows);
        Some(list.into_any_element())
    }

    /// The way to what is slow, which is Optimise's to say.
    fn slow(&self, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let title = match self.optimise.read(cx).offers() {
            // Looked into, and nothing is worth changing.
            Some((0, _)) => return None,
            Some((changes, share)) => format!(
                "{} would make this server do {} work",
                count(as_u64(changes), "change", "changes"),
                less(share)
            ),
            None => "What would make this server do less work".to_owned(),
        };
        Some(
            card(palette)
                .px(px(S4))
                .py(px(S3))
                .flex()
                .items_center()
                .gap(px(S3))
                .child(icon(Icon::Gauge, S6 - S1, palette.muted))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().semibold().truncate().child(title))
                        .child(div().small().text_color(rgb(palette.muted)).child(
                            "Slow queries, missing indexes and tables to vacuum are in Optimise.",
                        )),
                )
                .child(
                    Button::new("monitor-optimise", "See them")
                        .icon(Icon::Gauge)
                        .render(palette)
                        .debug_selector(|| "monitor-optimise".to_owned())
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(MonitorEvent::Optimise))),
                ),
        )
    }
}

fn as_u64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// A question about the server, for the person to send or change: figures
/// only, never what a session runs.
fn about(now: &Now) -> String {
    format!(
        "{} Is anything wrong, and what should I look at first?",
        facts(now)
    )
}

/// What a conversation's first question about the server starts with.
pub(super) const SLOW: &str = "What is slow right now?";

/// What is slow, asked with what Monitor sees: the wait that holds the
/// most up, or how the server stands.
pub(super) fn slow(now: &Now) -> String {
    let seen = now
        .stuck()
        .first()
        .map_or_else(|| facts(now), |chain| why(now, chain));
    format!("{SLOW} {seen}")
}

fn facts(now: &Now) -> String {
    let activity = &now.activity;
    let longest = now.longest().map_or_else(String::new, |(session, long)| {
        format!(
            ", and the longest transaction has been open for {} (session {})",
            going_on(long),
            session.pid
        )
    });
    format!(
        "This server has {} of {} connections in use, {} waiting on a lock{longest}.",
        activity.total,
        activity.max,
        count(as_u64(activity.waiting()), "session", "sessions"),
    )
}

/// Why a wait doesn't end, asked with who waits on whom and for how long.
pub(super) fn why(now: &Now, chain: &Chain) -> String {
    let head = now.activity.session(chain.head);
    let doing = head.map_or_else(String::new, |s| {
        let long = s
            .doing_for()
            .map_or_else(String::new, |long| format!(" for {}", going_on(long)));
        let doing = s.doing().trim_end_matches(" (you)").to_lowercase();
        format!(" ({}) is {doing}{long}", s.who())
    });
    let and = if doing.is_empty() { "" } else { ", and" };
    let waiting = as_u64(chain.waiters.len());
    let wait = if waiting == 1 { "waits" } else { "wait" };
    format!(
        "Session {}{doing}{and} {} {wait} on it. Why is it stuck, and what is the safest way out?",
        chain.head,
        count(waiting, "session", "sessions"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use sequelizer_engine::admin::Activity;

    fn session(pid: i32, state: State, secs: u64, on: &[i32]) -> Session {
        let long = Some(Duration::from_secs(secs));
        Session {
            pid,
            user: "app".into(),
            application: "returns-worker".into(),
            client: None,
            state,
            transaction_for: long,
            state_for: long,
            waiting: None,
            blocked_by: on.into(),
            query: Some("UPDATE refunds SET email = 'someone@example.com'".into()),
            may_signal: true,
            superuser: false,
            idle_timeout: None,
            since: None,
            ours: false,
        }
    }

    #[test]
    fn a_question_has_the_figures_and_never_a_statement() {
        let now = Now {
            at: 0,
            login: "app".into(),
            activity: Activity {
                sessions: vec![
                    session(4121, State::IdleInTransaction, 372, &[]),
                    session(5530, State::Active, 340, &[4121]),
                ],
                total: 42,
                max: 200,
                sees_all: true,
                ..Activity::default()
            },
            from_memory: None,
            upstream: None,
            copies: Vec::new(),
        };
        let stuck = now.stuck();
        assert_eq!(
            why(&now, &stuck[0]),
            "Session 4121 (returns-worker) is idle in a transaction for 6 m 12 s, and 1 session \
             waits on it. Why is it stuck, and what is the safest way out?"
        );
        assert_eq!(
            about(&now),
            "This server has 42 of 200 connections in use, 1 session waiting on a lock, and the \
             longest transaction has been open for 6 m 12 s (session 4121). Is anything wrong, \
             and what should I look at first?"
        );
        assert_eq!(
            wait_title(3, now.activity.session(4121)),
            "3 sessions are waiting on one that is doing nothing"
        );
        assert_eq!(
            wait_title(1, None),
            "1 session is waiting on one on another database"
        );
    }

    #[test]
    fn a_share_is_said_as_people_say_it() {
        assert_eq!(less(0.66), "two thirds less");
        assert_eq!(less(0.5), "half the");
        assert_eq!(less(0.01), "a little less");
    }
}
