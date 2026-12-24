//! Sessions: everyone connected to this database, and one of them looked
//! into.

use gpui::{
    AnyElement, Context, Div, IntoElement, ParentElement, SharedString, Stateful, Styled, div,
    prelude::*, px, rgb, uniform_list,
};
use sequelizer_engine::monitor::{Now, Which};
use sequelizer_engine::sessions::{Session, State};
use sequelizer_sql::Dialect;

use super::now::why;
use super::{Monitor, MonitorEvent, one_line, waiting_on};
use crate::assets::Icon;
use crate::shell::flat::nothing;
use crate::sql_text;
use crate::theme::Palette;
use crate::theme::size::{FLAT_ROW, PAGE, RADIUS, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, segmented};
use crate::units::{clock, count, going_on};

const SIDE: f32 = 300.;
const PID: f32 = 84.;
const WHO: f32 = 130.;
const DOING: f32 = 176.;
const LONG: f32 = 88.;
/// The most of a statement shown at the side.
const LINES: usize = 16;

/// A row's cells, in the columns' places.
fn cells(row: Div, cells: [AnyElement; 5]) -> Div {
    let [pid, who, doing, long, ran] = cells;
    let cell = |width: f32| div().w(px(width)).flex_none().px(px(S2 + 2.)).truncate();
    row.h(px(FLAT_ROW))
        .w_full()
        .flex()
        .items_center()
        .border_b_1()
        .child(cell(PID).flex().justify_end().child(pid))
        .child(cell(WHO).child(who))
        .child(cell(DOING).child(doing))
        .child(cell(LONG).flex().justify_end().child(long))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .px(px(S2 + 2.))
                .truncate()
                .child(ran),
        )
}

fn head(palette: &Palette) -> Div {
    let named = ["session", "who", "doing", "for", "statement"];
    cells(div(), named.map(IntoElement::into_any_element))
        .flex_none()
        .border_color(rgb(palette.line))
        .bg(rgb(palette.stripe))
        .small()
        .medium()
        .text_color(rgb(palette.muted))
}

/// What a session does or did last, in a sentence or two.
fn told(session: &Session, waiting: usize) -> String {
    let long = session.state_for.map(going_on);
    let ago = |before: &str| {
        long.as_ref()
            .map_or_else(|| before.to_owned(), |long| format!("{before} {long} ago"))
    };
    let going = |doing: &str| {
        long.as_ref()
            .map_or_else(|| doing.to_owned(), |long| format!("{doing} for {long}"))
    };
    let doing = match (session.blocked_by.first(), session.state) {
        (Some(on), _) => going(&format!("Has waited on session {on}")),
        (_, State::IdleInTransaction) => ago("Left its transaction open"),
        (_, State::Aborted) => ago("Left a failed transaction open"),
        (_, State::Active) => going("Has been running"),
        (_, State::Idle) => going("Has been idle"),
        (_, State::Other) => going("Has been busy"),
        (_, State::Hidden) => "Only its own login may see what it does".to_owned(),
    };
    match waiting {
        0 => format!("{doing}."),
        1 => format!("{doing}. 1 session waits on it."),
        n => format!("{doing}. {n} sessions wait on it."),
    }
}

impl Monitor {
    pub(super) fn sessions_page(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let now = self.now();
        let listed = now.map_or(0, |now| now.listed(self.which).len());
        let rows = if listed == 0 {
            let empty = now.map(|_| {
                let (title, said) = match self.which {
                    Which::Waiting => ("Nothing is waiting", "No session waits on another."),
                    Which::Running => ("Nothing is running", "No statement is under way."),
                    Which::All | Which::Idle => ("Nobody else is here", "No other session is."),
                };
                div()
                    .px(px(PAGE))
                    .child(nothing(title.to_owned(), said, palette))
            });
            div().flex_1().children(empty).into_any_element()
        } else {
            uniform_list(
                "monitor-sessions-rows",
                listed,
                cx.processor(|view, range: std::ops::Range<usize>, _, cx| {
                    let palette = crate::theme::palette(cx);
                    let listed = view.now().map(|now| now.listed(view.which));
                    let listed = listed.unwrap_or_default();
                    let shown = listed.get(range).unwrap_or_default().iter();
                    shown
                        .map(|session| view.session_row(session, palette, cx))
                        .collect::<Vec<_>>()
                }),
            )
            .flex_1()
            .into_any_element()
        };
        let more = now.filter(|now| now.activity.more).map(|now| {
            div()
                .flex_none()
                .px(px(PAGE))
                .py(px(S2))
                .small()
                .text_color(rgb(palette.muted))
                .child(format!(
                    "The {} that matter most: whoever waits or is waited on, then the longest.",
                    now.activity.sessions.len()
                ))
        });
        div()
            .size_full()
            .flex()
            .bg(rgb(palette.work))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(self.sessions_top(palette, cx))
                    .child(head(palette))
                    .child(rows)
                    .children(more),
            )
            .children(
                now.zip(self.picked)
                    .map(|(now, pid)| self.looked_into(now, pid, palette, cx)),
            )
            .into_any_element()
    }

    /// The page's name, Pause, and which sessions are listed.
    fn sessions_top(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let now = self.now();
        let connected = now.map_or_else(String::new, |now| {
            format!("{} connected. ", now.activity.total)
        });
        let choices = Which::ALL.map(|which| (which, which.words(), None));
        div()
            .flex_none()
            .px(px(PAGE))
            .py(px(S3))
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().heading().child("Sessions"))
                            .child(
                                div()
                                    .truncate()
                                    .text_color(rgb(palette.muted))
                                    .child(format!("{connected}{}", self.how_new())),
                            ),
                    )
                    .child(self.pause_button(palette, cx)),
            )
            .child(div().flex().child(segmented(
                palette,
                "monitor-which",
                choices,
                self.which,
                cx,
                |view, which, _, cx| {
                    view.which = which;
                    cx.notify();
                },
            )))
    }

    fn session_row(
        &self,
        session: &Session,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let pid = session.pid;
        let picked = self.picked == Some(pid);
        let quiet = matches!(session.state, State::Idle | State::Hidden);
        // An idle session's last statement is over: at the side only.
        let ran = session.query.as_deref().filter(|_| !quiet);
        let long = session.doing_for().map_or_else(String::new, going_on);
        cells(
            div(),
            [
                div().mono().child(pid.to_string()).into_any_element(),
                div()
                    .truncate()
                    .child(SharedString::new(session.who()))
                    .into_any_element(),
                div().truncate().child(session.doing()).into_any_element(),
                div().tabular().child(long).into_any_element(),
                div()
                    .mono()
                    .truncate()
                    .child(ran.map_or_else(String::new, one_line))
                    .into_any_element(),
            ],
        )
        .id(("session", pid.unsigned_abs()))
        .debug_selector(move || format!("session-{pid}"))
        .border_color(rgb(palette.line))
        .cursor_pointer()
        .when(quiet, |d| d.text_color(rgb(palette.muted)))
        .when(picked, |d| d.bg(rgb(palette.selection)))
        .when(!picked, |d| d.hover(|s| s.bg(rgb(palette.stripe))))
        .on_click(cx.listener(move |view, _, _, cx| view.pick(pid, cx)))
    }

    /// The session pressed: who, since when, what it runs, and the way to
    /// end it.
    fn looked_into(&self, now: &Now, pid: i32, palette: &Palette, cx: &Context<Self>) -> Div {
        let side = div()
            .debug_selector(|| "monitor-side".to_owned())
            .w(px(SIDE))
            .flex_none()
            .h_full()
            .overflow_hidden()
            .border_l_1()
            .border_color(rgb(palette.line))
            .p(px(S4))
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(div().title().child(format!("Session {pid}")));
        let Some(session) = now.activity.session(pid) else {
            return side.child(
                div()
                    .text_color(rgb(palette.muted))
                    .child("It has ended since you pressed it."),
            );
        };
        let waiting = waiting_on(now, pid);
        let sql = session
            .query
            .as_deref()
            .filter(|sql| session.state != State::Hidden && !sql.trim().is_empty())
            .map(|sql| {
                let laid = sequelizer_sql::lay_out(Dialect::Postgres, sql);
                div()
                    .p(px(S3))
                    .rounded(px(RADIUS))
                    .bg(rgb(palette.stripe))
                    .overflow_hidden()
                    .children(
                        sql_text::lines(&laid, Dialect::Postgres, LINES, palette)
                            .into_iter()
                            .map(Styled::whitespace_normal),
                    )
            });
        let stuck = waiting > 0 || !session.blocked_by.is_empty();
        let ask = (stuck && self.ai_on(cx)).then(|| {
            let chains = now.activity.chains();
            let chain = chains.iter().find(|chain| {
                chain.head == pid || chain.waiters.iter().any(|(waiter, _)| *waiter == pid)
            });
            let asked = chain.map_or_else(String::new, |chain| why(now, chain));
            Button::new("monitor-why-one", "Ask why it is stuck")
                .kind(Kind::Quiet)
                .icon(Icon::Chat)
                .render(palette)
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(MonitorEvent::Ask(asked.clone())); // may be pressed again
                }))
        });
        side.child(
            div()
                .text_color(rgb(palette.muted))
                .child(self.whose(session, now.at)),
        )
        .children(sql)
        .child(
            div()
                .text_color(rgb(palette.muted))
                .child(told(session, waiting)),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(S1))
                // This window's own is closed with the window.
                .when(!session.ours, |d| {
                    d.child(
                        Button::new("monitor-end-one", "Open the SQL to end it")
                            .icon(Icon::Code)
                            .render(palette)
                            .debug_selector(|| "monitor-end-one".to_owned())
                            .on_click(cx.listener(move |view, _, _, cx| view.end(pid, cx))),
                    )
                })
                .children(ask),
        )
    }

    /// "returns-worker as app, from 10.0.4.12, since 13:02".
    fn whose(&self, session: &Session, now: i64) -> String {
        let who = session.who();
        let login = if *who == *session.user {
            String::new()
        } else {
            format!(" as {}", session.user)
        };
        let from = session
            .client
            .as_ref()
            .map_or_else(String::new, |client| format!(", from {client}"));
        let since = session.since.map_or_else(String::new, |since| {
            let (at, now) = (since + self.offset, now + self.offset);
            match now.div_euclid(86_400) - at.div_euclid(86_400) {
                0 => format!(", since {}", clock(at)),
                1 => format!(", since yesterday at {}", clock(at)),
                days => {
                    let days = u64::try_from(days).unwrap_or(0);
                    format!(", for {}", count(days, "day", "days"))
                }
            }
        });
        format!("{who}{login}{from}{since}")
    }
}
