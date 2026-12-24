//! The Admin overview (the `A1 AdminHome` board's home): the server, not
//! the data. Four figures (sessions, the oldest unfrozen transaction, dead
//! rows, replicas) and what needs an admin, most urgent first, each with
//! why and its exact SQL, and a button to the page that deals with it.
//! Read every ten seconds while shown.

use gpui::{
    AnyElement, Context, Div, IntoElement, ParentElement, SharedString, Styled, div, prelude::*,
    px, rgb,
};
use sequelizer_engine::admin::Signal;
use sequelizer_engine::admin::{Activity, Oldest, Replicas, State, Upkeep, Urgency};
use sequelizer_pg::admin::signal_sql;

use super::maintenance::urgency_chip;
use super::sessions::{Figure, figures_card, held_for, note_card};
use super::{AdminView, Got, Page, Read};
use crate::theme::Palette;
use crate::theme::size::{RADIUS, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind};
use crate::units;

/// The most things listed as needing an admin.
const TODO: usize = 6;

/// One thing that needs an admin, and where it is dealt with.
struct Todo {
    urgency: Urgency,
    title: String,
    why: String,
    sql: String,
    go: &'static str,
    page: Page,
}

impl AdminView {
    pub(super) fn overview_page(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        if self.connection().is_none() {
            return self.signed_in_card(palette, cx);
        }
        let activity = match &self.read {
            Read::Ready { activity, .. } => Some(&**activity),
            Read::Nothing | Read::Failed(_) => None,
        };
        let upkeep = match &self.upkeep {
            Got::Ready(upkeep, _) => upkeep,
            Got::Failed(message) => {
                return note_card(
                    "The server's state couldn't be read",
                    message.to_string(),
                    palette.danger,
                    palette,
                );
            }
            Got::Nothing => return div().into_any_element(),
        };
        let todo = todo(activity, upkeep);
        div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(figures_card(&figures(activity, upkeep), palette))
            .child(if todo.is_empty() {
                note_card(
                    "✓ Nothing needs an admin right now",
                    "No session holds others up, and autovacuum is keeping up with every table."
                        .to_owned(),
                    palette.ok,
                    palette,
                )
            } else {
                Self::todo_card(&todo, palette, cx)
            })
            .child(
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child(sequelizer_pg::upkeep::SOURCES),
            )
            .into_any_element()
    }

    fn todo_card(todo: &[Todo], palette: &Palette, cx: &Context<Self>) -> AnyElement {
        crate::shell::flat::card(palette)
            .debug_selector(|| "admin-todo".to_owned())
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(S4))
                    .py(px(S3))
                    .flex()
                    .items_baseline()
                    .gap(px(S3))
                    .border_b_1()
                    .border_color(rgb(palette.border))
                    .child(
                        div()
                            .body()
                            .semibold()
                            .child("Needs an admin, most urgent first"),
                    )
                    .child(
                        div()
                            .small()
                            .text_color(rgb(palette.muted))
                            .child("Each says why and shows the exact SQL; nothing runs from here"),
                    ),
            )
            .children(
                todo.iter()
                    .enumerate()
                    .map(|(index, item)| Self::todo_row(index, item, palette, cx)),
            )
            .into_any_element()
    }

    fn todo_row(index: usize, item: &Todo, palette: &Palette, cx: &Context<Self>) -> Div {
        let page = item.page;
        div()
            .px(px(S4))
            .py(px(S3))
            .flex()
            .items_start()
            .gap(px(S3))
            .when(index > 0, |d| {
                d.border_t_1().border_color(rgb(palette.line))
            })
            .child(
                div()
                    .w(px(84.))
                    .flex_none()
                    .flex()
                    .child(urgency_chip(item.urgency, palette)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(div().body().semibold().child(item.title.clone()))
                    .child(
                        div()
                            .body()
                            .text_color(rgb(palette.muted))
                            .child(item.why.clone()),
                    )
                    // The SQL under its reason, as wide as the text: the
                    // row fits however narrow the page is.
                    .child(
                        div()
                            .mt(px(S1))
                            .max_w_full()
                            .p(px(S1))
                            .px(px(S2))
                            .rounded(px(RADIUS))
                            .bg(rgb(palette.stripe))
                            .mono()
                            .truncate()
                            .child(item.sql.clone()),
                    ),
            )
            .child(
                div().flex_none().flex().justify_end().child(
                    Button::new(SharedString::from(format!("todo-{index}")), item.go)
                        .kind(Kind::Secondary)
                        .small()
                        .render(palette)
                        .on_click(cx.listener(move |view, _, _, cx| view.show(page, cx))),
                ),
            )
    }
}

/// Sessions, the oldest unfrozen transaction, dead rows and replicas.
fn figures(activity: Option<&Activity>, upkeep: &Upkeep) -> [Figure; 4] {
    [
        sessions_figure(activity),
        oldest_figure(upkeep.oldest.as_ref()),
        match &upkeep.dead {
            Some(dead) => Figure {
                label: "Dead rows",
                value: units::bytes(dead.bytes),
                note: format!("{}% of {}", dead.percent, dead.table),
                alarm: dead.percent >= 20,
            },
            None => Figure {
                label: "Dead rows",
                value: "few".to_owned(),
                note: "no table has 10,000".to_owned(),
                alarm: false,
            },
        },
        replicas_figure(&upkeep.replicas),
    ]
}

fn sessions_figure(activity: Option<&Activity>) -> Figure {
    let Some(a) = activity else {
        return Figure {
            label: "Sessions",
            value: "…".to_owned(),
            note: "reading".to_owned(),
            alarm: false,
        };
    };
    let count = |state: fn(State) -> bool| a.sessions.iter().filter(|s| state(s.state)).count();
    Figure {
        label: "Sessions",
        value: format!("{} / {}", a.total, a.max),
        note: if a.sees_all {
            format!(
                "{} active · {} idle in transaction · {} waiting",
                count(|s| s == State::Active),
                count(State::idle_in_transaction),
                a.waiting()
            )
        } else {
            "others' states are hidden from this login".to_owned()
        },
        alarm: a.max > 0 && a.total * 10 >= a.max * 9,
    }
}

fn oldest_figure(oldest: Option<&Oldest>) -> Figure {
    let Some(o) = oldest else {
        return Figure {
            label: "Oldest unfrozen",
            value: "?".to_owned(),
            note: "couldn't be read".to_owned(),
            alarm: false,
        };
    };
    let value = match o.age {
        1_000_000_000.. => format!("{:.2} B", o.share * 2.147_483_648),
        1_000_000.. => format!("{} M", o.age / 1_000_000),
        age => units::grouped(age),
    };
    let share = (o.share * 100.0).round();
    Figure {
        label: "Oldest unfrozen",
        value,
        note: format!(
            "{share}% to wraparound{}",
            o.table
                .as_deref()
                .map_or_else(String::new, |table| format!(" · {table}"))
        ),
        alarm: o.overdue,
    }
}

fn replicas_figure(replicas: &Replicas) -> Figure {
    match replicas {
        Replicas::None => Figure {
            label: "Replica lag",
            value: "none".to_owned(),
            note: "no replica streams from this server".to_owned(),
            alarm: false,
        },
        Replicas::Hidden(count) => Figure {
            label: "Replica lag",
            value: "?".to_owned(),
            note: format!(
                "{} connected; lag hidden from this login",
                units::count(u64::from(*count), "replica", "replicas")
            ),
            alarm: false,
        },
        Replicas::Lag {
            count,
            name,
            behind,
        } => Figure {
            label: "Replica lag",
            value: behind.map_or_else(|| "0 s".to_owned(), held_for),
            note: format!(
                "{} · {} streaming",
                if name.is_empty() { "unnamed" } else { name },
                count
            ),
            alarm: behind.is_some_and(|b| b.as_secs() >= 60),
        },
    }
}

/// What needs an admin: sessions holding others up, then jobs and the
/// setting worth changing, most urgent first.
fn todo(activity: Option<&Activity>, upkeep: &Upkeep) -> Vec<Todo> {
    let held = activity.into_iter().flat_map(|a| {
        a.chains().into_iter().filter_map(move |chain| {
            let head = a.session(chain.head)?;
            Some(Todo {
                urgency: Urgency::Now,
                title: format!(
                    "Session {} ({}) holds up {}",
                    head.pid,
                    if head.application.is_empty() {
                        &head.user
                    } else {
                        &head.application
                    },
                    units::count(
                        u64::try_from(chain.waiters.len()).unwrap_or(u64::MAX),
                        "other",
                        "others"
                    )
                ),
                why: format!(
                    "{}{}.",
                    head.state.words(),
                    head.state_for
                        .map_or_else(String::new, |d| format!(" for {}", held_for(d)))
                )
                .chars()
                .enumerate()
                .map(|(i, c)| if i == 0 { c.to_ascii_uppercase() } else { c })
                .collect(),
                sql: signal_sql(Signal::Terminate, head.pid),
                go: "Review and end…",
                page: Page::Sessions,
            })
        })
    });
    let jobs = upkeep
        .jobs
        .iter()
        .filter(|job| job.urgency <= Urgency::Soon)
        .map(|job| Todo {
            urgency: job.urgency,
            title: job.title.to_string(),
            why: job.why.to_string(),
            sql: job.sql.to_string(),
            go: "Plan it",
            page: Page::Maintenance,
        });
    let setting = upkeep.setting.iter().map(|note| Todo {
        urgency: note.urgency,
        title: note.title.to_string(),
        why: note.why.to_string(),
        sql: note.sql.to_string(),
        go: "See setting",
        page: Page::Settings,
    });
    let mut all: Vec<Todo> = held.chain(jobs).chain(setting).collect();
    // Stable: sessions first within Now, then the order each came in.
    all.sort_by_key(|item| item.urgency);
    all.truncate(TODO);
    all
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use sequelizer_engine::admin::{Dead, Job, Note, Session, Work, WorkKind};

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
            query: None,
            may_signal: true,
            superuser: false,
            idle_timeout: None,
            since: None,
            ours: false,
        }
    }

    fn job(urgency: Urgency, title: &str) -> Job {
        Job {
            urgency,
            work: Work {
                kind: WorkKind::Vacuum,
                schema: "public".into(),
                table: "t".into(),
            },
            title: title.into(),
            why: "".into(),
            sql: "VACUUM t;".into(),
            lock: "".into(),
            impact: "".into(),
            may: true,
        }
    }

    #[test]
    fn a_blocker_comes_first_then_jobs_and_the_setting_by_urgency() {
        let activity = Activity {
            sessions: vec![
                session(4121, State::IdleInTransaction, &[]),
                session(5530, State::Active, &[4121]),
            ],
            idle: 1,
            total: 2,
            max: 100,
            sees_all: true,
            more: false,
        };
        let upkeep = Upkeep {
            jobs: vec![
                job(Urgency::ThisWeek, "Freeze audit.events"),
                job(Urgency::Tidy, "Analyze t"),
                job(Urgency::Soon, "Vacuum order_events"),
            ],
            setting: Some(Note {
                urgency: Urgency::Soon,
                title: "Stop idle transactions holding locks".into(),
                why: "".into(),
                sql: "".into(),
            }),
            dead: Some(Dead {
                table: "public.order_events".into(),
                rows: 14,
                percent: 18,
                bytes: 12 << 30,
            }),
            ..Upkeep::default()
        };
        let titles: Vec<String> = todo(Some(&activity), &upkeep)
            .into_iter()
            .map(|t| t.title)
            .collect();
        assert_eq!(
            titles,
            [
                "Session 4121 (admin_dashboard) holds up 1 other",
                "Freeze audit.events",
                "Vacuum order_events",
                "Stop idle transactions holding locks"
            ]
        );
        let f = figures(Some(&activity), &upkeep);
        assert_eq!(f[0].note, "1 active · 1 idle in transaction · 1 waiting");
        assert_eq!(f[2].note, "18% of public.order_events");
        assert_eq!(f[3].value, "none");
    }

    #[test]
    fn the_oldest_transaction_reads_in_billions_or_millions() {
        let oldest = |age: u64| Oldest {
            age,
            table: Some("audit.events".into()),
            #[expect(clippy::cast_precision_loss, reason = "a test's round numbers")]
            share: age as f64 / 2_147_483_648.0,
            overdue: true,
        };
        assert_eq!(oldest_figure(Some(&oldest(1_340_000_000))).value, "1.34 B");
        assert_eq!(
            oldest_figure(Some(&oldest(1_340_000_000))).note,
            "62% to wraparound · audit.events"
        );
        assert_eq!(oldest_figure(Some(&oldest(41_000_000))).value, "41 M");
        assert_eq!(oldest_figure(Some(&oldest(4_100))).value, "4,100");
    }
}
