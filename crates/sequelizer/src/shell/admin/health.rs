//! Health (the `7b Health` board): where the database spends its time,
//! vacuum and freeze, replication and reads. Read every minute while shown.
//!
//! Statement times are the server's totals since it last reset them. A
//! day, a week or a month is the difference from a reading Health keeps
//! on this Mac (at most hourly, while it is shown; ids and counts, never a
//! statement's text), so a span is offered once a reading that old exists,
//! and says where it starts. A statement opens in a query tab: Health
//! never runs anything but its reads, and creating the statistics, once
//! confirmed.

use gpui::{
    AnyElement, ClipboardItem, Context, Div, IntoElement, ParentElement, SharedString, Styled,
    Task, Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::health::{
    Health, Io, Reading, Replication, Statements, Totals, VacuumFacts, baseline, keep_now, stale,
};
use sequelizer_pg::health::CREATE_STATEMENTS_SQL;

use super::sessions::{held_for, note_card};
use super::{Action, AdminEvent, AdminView, Got};
use crate::local::Local;
use crate::theme::Palette;
use crate::theme::size::{RADIUS, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, segmented};
use crate::units;

/// How many statements are listed; the rest are one line.
const LISTED: usize = 8;
/// About 2³¹ transactions: where Postgres stops taking writes.
const WRAPAROUND: f64 = 2_147_483_648.0;
const DAY: i64 = 86_400;

/// The span statement times cover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Span {
    /// Since the server last reset its statistics.
    #[default]
    Reset,
    Day,
    Week,
    Month,
}

impl Span {
    const fn seconds(self) -> Option<i64> {
        match self {
            Self::Reset => None,
            Self::Day => Some(DAY),
            Self::Week => Some(7 * DAY),
            Self::Month => Some(30 * DAY),
        }
    }

    const fn about(self) -> &'static str {
        match self {
            Self::Reset => "",
            Self::Day => "a day",
            Self::Week => "a week",
            Self::Month => "a month",
        }
    }

    /// `SEQUELIZER_DEV_ADMIN_SPAN`.
    pub(super) fn from_dev(value: Option<&str>) -> Self {
        match value {
            Some("day") => Self::Day,
            Some("week") => Self::Week,
            Some("month") => Self::Month,
            _ => Self::Reset,
        }
    }
}

/// The readings Health keeps on this Mac, and the one its span starts
/// from.
#[derive(Default)]
pub(super) struct Readings {
    /// When each kept reading was taken; unknown until first asked.
    taken: Option<Vec<i64>>,
    /// The reading the span starts from, when there is one.
    baseline: Option<Reading>,
    asking: Option<Task<()>>,
}

/// How much a row wants looking at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    Calm,
    Warn,
    Alarm,
}

/// A table's line in Vacuum and freeze.
#[derive(Debug, Clone, PartialEq)]
struct VacuumRow {
    table: String,
    what: String,
    value: String,
    /// How full the bar is, 0 to 1.
    fill: f32,
    level: Level,
}

/// A line in Replication or IO: what, its value, how much it matters.
type Line = (String, String, Level);

impl AdminView {
    /// Where readings of this server are kept: the login too, since what a
    /// login may read decides what a reading holds.
    fn reading_key(&self) -> Option<String> {
        let login = self.login()?;
        let target = &self.place.target;
        Some(format!(
            "{login}@{}:{}/{}",
            target.host, target.port, target.database
        ))
    }

    /// After a read: keeps a reading if the newest is an hour old (or none
    /// is known), forgets stale ones, and finds the span's start.
    pub(super) fn keep_reading(&mut self, cx: &Context<Self>) {
        let Some(Health { at, statements, .. }) = self.health.ready() else {
            return;
        };
        let Statements::Ready(totals) = statements else {
            return;
        };
        let wanted = self
            .readings
            .taken
            .as_deref()
            .is_none_or(|taken| keep_now(taken, *at));
        let reading = wanted.then(|| totals.reading(*at));
        self.ask_readings(reading, *at, cx);
    }

    /// Asks the store to keep `reading` (if given) and for the span's
    /// starting reading, measured back from `now`.
    fn ask_readings(&mut self, reading: Option<Reading>, now: i64, cx: &Context<Self>) {
        let Some(key) = self.reading_key() else {
            return;
        };
        let span = self.span.seconds();
        let asking = cx.global::<Local>().ask(move |store| {
            let mut taken = store.health_readings(&key).unwrap_or_default();
            if let Some(reading) = reading.filter(|_| keep_now(&taken, now)) {
                taken.push(reading.taken);
                let stale = stale(&taken, now);
                // A reading that can't be kept leaves the spans as they were.
                store.keep_health_reading(&key, &reading, &stale).ok();
                taken.retain(|t| !stale.contains(t));
            }
            let start = span.and_then(|span| baseline(&taken, now, span));
            let base = start.and_then(|t| store.health_reading(&key, t).ok().flatten());
            (taken, base)
        });
        self.readings.asking = Some(cx.spawn(async move |view, cx| {
            let Some((taken, base)) = asking.await else {
                return;
            };
            view.update(cx, |view, cx| {
                view.readings.taken = Some(taken);
                view.readings.baseline = base;
                cx.notify();
            })
            .ok();
        }));
    }

    fn pick_span(&mut self, span: Span, _: &mut Window, cx: &mut Context<Self>) {
        self.span = span;
        self.readings.baseline = None;
        if let Some(health) = self.health.ready() {
            let at = health.at;
            self.ask_readings(None, at, cx);
        }
        cx.notify();
    }

    pub(super) fn health_page(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        if self.connection().is_none() {
            return self.signed_in_card(palette, cx);
        }
        let health = match &self.health {
            Got::Ready(health, _) => health,
            Got::Failed(message) => {
                return note_card(
                    "Health couldn't be read",
                    message.to_string(),
                    palette.danger,
                    palette,
                );
            }
            Got::Nothing => return div().into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(S4))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.statements_card(health, palette, cx)),
                    )
                    .child(
                        div()
                            .w(px(420.))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .gap(px(S4))
                            .child(side_card(
                                "Vacuum and freeze",
                                vacuum_card(&health.tables, health.vacuum, palette),
                                palette,
                            ))
                            .child(side_card(
                                "Replication",
                                lines(&self.replication_lines(&health.replication), palette),
                                palette,
                            ))
                            .child(side_card(
                                "Reads",
                                lines(&self.io_lines(&health.io), palette),
                                palette,
                            )),
                    ),
            )
            .child(
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child(sequelizer_pg::health::SOURCES),
            )
            .into_any_element()
    }

    fn statements_card(
        &self,
        health: &Health,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let totals = match &health.statements {
            Statements::Ready(totals) => totals,
            Statements::NotLoaded => return not_loaded_card(palette),
            Statements::NotCreated { may } => return Self::not_created_card(*may, palette, cx),
        };
        let head = div()
            .px(px(S4))
            .py(px(S3))
            .flex()
            .items_center()
            .gap(px(S3))
            .border_b_1()
            .border_color(rgb(palette.border))
            .child(
                div()
                    .flex_1()
                    .body()
                    .semibold()
                    .child("Where the database spends its time"),
            )
            .child(segmented(
                palette,
                "admin-health-span",
                [
                    (Span::Reset, "Since reset", None),
                    (Span::Day, "24 h", None),
                    (Span::Week, "7 days", None),
                    (Span::Month, "30 days", None),
                ],
                self.span,
                cx,
                Self::pick_span,
            ));
        let card = crate::shell::table::card(palette)
            .debug_selector(|| "admin-statements".to_owned())
            .flex()
            .flex_col()
            .child(head);
        let shown = match self.span_totals(totals) {
            Ok(shown) => shown,
            Err(words) => {
                return card
                    .child(
                        div()
                            .p(px(S4))
                            .body()
                            .text_color(rgb(palette.muted))
                            .child(words),
                    )
                    .into_any_element();
            }
        };
        card.child(
            div()
                .px(px(S4))
                .pt(px(S2))
                .caption()
                .text_color(rgb(palette.muted))
                .child(self.span_words(health.at, totals)),
        )
        .child(Self::statement_rows(&shown, palette, cx))
        .into_any_element()
    }

    /// The span's totals, or why there are none yet.
    fn span_totals(&self, totals: &Totals) -> Result<Totals, String> {
        if self.span == Span::Reset {
            // The list is drawn from it; the totals are the server's own.
            return Ok(totals.clone());
        }
        let Some(base) = &self.readings.baseline else {
            let first = self
                .readings
                .taken
                .as_deref()
                .and_then(|taken| taken.first().copied());
            return Err(format!(
                "No reading from about {} ago yet. Health keeps a reading of these totals each \
                 hour it is shown on this Mac (statement ids and counts, never their text){}. \
                 Since reset shows everything the server has counted.",
                self.span.about(),
                first.map_or_else(String::new, |t| format!(
                    "; the oldest is from {}",
                    self.when(t)
                ))
            ));
        };
        totals.since(base).ok_or_else(|| {
            format!(
                "The server's statement statistics were reset after the reading from {}, so \
                 there is nothing to measure from. Since reset shows everything counted since.",
                self.when(base.taken)
            )
        })
    }

    fn span_words(&self, at: i64, totals: &Totals) -> String {
        match (&self.readings.baseline, self.span) {
            (Some(base), Span::Day | Span::Week | Span::Month) => format!(
                "Since {} ({}), measured from a reading Health kept on this Mac.",
                self.when(base.taken),
                held_for(std::time::Duration::from_secs(
                    u64::try_from(at - base.taken).unwrap_or(0)
                ))
            ),
            _ => match totals.reset {
                Some(reset) => format!(
                    "Since the server reset these statistics on {} ({}).",
                    self.when(reset),
                    held_for(std::time::Duration::from_secs(
                        u64::try_from(at - reset).unwrap_or(0)
                    ))
                ),
                None => "Since the server began counting.".to_owned(),
            },
        }
    }

    /// A time on this Mac's clock: "28 Oct 14:02".
    fn when(&self, epoch: i64) -> String {
        let local = epoch + self.offset.unwrap_or(0);
        let (_, month, day) = units::civil(local.div_euclid(DAY));
        let minute = local.rem_euclid(DAY) / 60;
        format!(
            "{day} {} {:02}:{:02}",
            units::month_name(month),
            minute / 60,
            minute % 60
        )
    }

    fn statement_rows(totals: &Totals, palette: &Palette, cx: &Context<Self>) -> Div {
        let whole = totals.all.total_ms.max(f64::MIN_POSITIVE);
        let listed: Vec<_> = totals.statements.iter().take(LISTED).collect();
        // Bars are scaled to the longest one drawn, the hidden row's included.
        let most = listed
            .first()
            .map_or(0.0, |s| s.total_ms)
            .max(totals.hidden.total_ms)
            .max(f64::MIN_POSITIVE)
            / whole;
        let head = div()
            .px(px(S4))
            .py(px(S2))
            .flex()
            .gap(px(S3))
            .small()
            .semibold()
            .text_color(rgb(palette.muted))
            .child(div().flex_1().child("Statement"))
            .child(div().w(px(COUNT)).flex().justify_end().child("Calls"))
            .child(div().w(px(COUNT)).flex().justify_end().child("Mean"))
            .child(div().w(px(SHARE)).child("Share of time"));
        let shown_ms: f64 = listed.iter().map(|s| s.total_ms).sum();
        let rest_ms = (totals.all.total_ms - shown_ms - totals.hidden.total_ms).max(0.0);
        let rest = totals
            .all
            .count
            .saturating_sub(u64::try_from(listed.len()).unwrap_or(0))
            .saturating_sub(totals.hidden.count);
        div()
            .flex()
            .flex_col()
            .child(head)
            .children(listed.iter().enumerate().map(|(index, s)| {
                let share = s.total_ms / whole;
                // Its text, copied for the query tab it opens.
                let sql: Box<str> = Box::clone(&s.query);
                statement_row(
                    index,
                    one_line(&s.query),
                    format!("{} · {} each", s.login, rows_each(s.rows, s.calls)),
                    (units::grouped(s.calls), ms(s.mean_ms())),
                    (share, share / most),
                    palette,
                )
                .cursor_pointer()
                .hover(|d| d.bg(rgb(palette.stripe)))
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(AdminEvent::OpenSql(Box::clone(&sql)));
                }))
            }))
            .when(totals.hidden.calls > 0, |d| {
                d.child(Self::hidden_row(totals, whole, most, palette))
            })
            .when(rest > 0, |d| {
                d.child(statement_row(
                    usize::MAX,
                    format!("{} more statements", units::grouped(rest)),
                    "each less time than those above".to_owned(),
                    (String::new(), String::new()),
                    (rest_ms / whole, rest_ms / whole / most),
                    palette,
                ))
            })
    }

    /// Other logins' statements, counted but not readable by this one.
    fn hidden_row(
        totals: &Totals,
        whole: f64,
        most: f64,
        palette: &Palette,
    ) -> gpui::Stateful<Div> {
        let share = totals.hidden.total_ms / whole;
        statement_row(
            usize::MAX - 1,
            format!(
                "{} statements of other logins",
                units::grouped(totals.hidden.count)
            ),
            "their text is hidden from this login".to_owned(),
            (units::grouped(totals.hidden.calls), String::new()),
            (share, share / most),
            palette,
        )
    }

    fn not_created_card(may: bool, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let card = install_card(
            "Statement statistics aren't created in this database",
            "The server loads pg_stat_statements, but this database hasn't created it. One \
             statement does, and it counts from then on.",
            CREATE_STATEMENTS_SQL,
            palette,
        );
        card.child(
            div()
                .flex()
                .items_center()
                .gap(px(S2))
                .children(may.then(|| {
                    Button::new("health-create", "Create…")
                        .kind(Kind::Secondary)
                        .small()
                        .render(palette)
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.ask(Action::CreateStatementStats, window, cx);
                        }))
                }))
                .child(copy_button(
                    "health-create-copy",
                    CREATE_STATEMENTS_SQL,
                    palette,
                ))
                .children((!may).then(|| {
                    div()
                        .small()
                        .text_color(rgb(palette.muted))
                        .child("Creating it takes a superuser: copy the statement for one.")
                })),
        )
        .into_any_element()
    }

    /// What creating the statistics does, before it runs.
    pub(super) fn create_stats_body(palette: &Palette) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(div().body().child(
                "Creates pg_stat_statements in this database: a view and a few functions. \
                 It counts every statement from now on; nothing before is recovered.",
            ))
            .child(
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child("Needs a superuser. Kept in this Mac's audit log."),
            )
    }

    fn replication_lines(&self, replication: &Replication) -> Vec<Line> {
        let mut lines: Vec<Line> = Vec::new();
        if let Some(upstream) = replication.upstream {
            lines.push(match (upstream.receiving, upstream.lag) {
                (false, _) => (
                    "This server is a replica".to_owned(),
                    "not receiving changes".to_owned(),
                    Level::Alarm,
                ),
                (true, lag) => (
                    "This server is a replica".to_owned(),
                    format!(
                        "replay lag {}",
                        lag.map_or_else(|| "0 s".to_owned(), held_for)
                    ),
                    if lag.is_some_and(|lag| lag.as_secs() >= 60) {
                        Level::Warn
                    } else {
                        Level::Calm
                    },
                ),
            });
        }
        lines.extend(replication.replicas.iter().map(|r| {
            let name = if r.name.is_empty() {
                "unnamed"
            } else {
                &r.name
            };
            if r.hidden {
                (
                    name.to_owned(),
                    "state and lag hidden from this login".to_owned(),
                    Level::Calm,
                )
            } else {
                (
                    format!("{name} · {} · {}", r.state, r.sync),
                    format!(
                        "replay lag {}",
                        r.replay_lag.map_or_else(|| "0 s".to_owned(), held_for)
                    ),
                    if r.replay_lag.is_some_and(|lag| lag.as_secs() >= 60) {
                        Level::Warn
                    } else {
                        Level::Calm
                    },
                )
            }
        }));
        if let Some(archive) = replication.archive {
            let failing = archive.failed > 0 && archive.last_failed > archive.last_archived;
            lines.push((
                "Write-ahead log archive".to_owned(),
                format!(
                    "{} · {} failed",
                    archive.last_archived.map_or_else(
                        || "nothing archived yet".to_owned(),
                        |t| format!("last archived {}", self.when(t))
                    ),
                    units::grouped(archive.failed)
                ),
                if failing { Level::Alarm } else { Level::Calm },
            ));
        }
        if lines.is_empty() {
            lines.push((
                "No replicas, and the write-ahead log isn't archived: nothing to watch here."
                    .to_owned(),
                String::new(),
                Level::Calm,
            ));
        }
        lines
    }

    fn io_lines(&self, io: &Io) -> Vec<Line> {
        let since = io
            .since
            .map_or_else(String::new, |t| format!(" since {}", self.when(t)));
        let mut lines: Vec<Line> = Vec::new();
        if let Some(hit) = io.hit {
            lines.push((
                "Found in the buffer cache".to_owned(),
                format!("{:.1} % of reads", hit * 100.0),
                if hit < 0.95 { Level::Warn } else { Level::Calm },
            ));
        }
        match &io.reads {
            Some(reads) => {
                let all: u64 = reads.iter().map(|(_, n)| n).sum();
                lines.extend(reads.iter().take(2).map(|(kind, n)| {
                    (
                        format!("{} read from disk", kind_words(kind)),
                        format!("{} of all reads", units::percent(units::fraction(*n, all))),
                        Level::Calm,
                    )
                }));
            }
            None if !self.place.io_stats => lines.push((
                "Reads by kind of process".to_owned(),
                "needs PostgreSQL 16".to_owned(),
                Level::Calm,
            )),
            None => {}
        }
        lines.push((
            format!("Temporary files{since}"),
            format!(
                "{} in {}",
                units::bytes(io.temp_bytes),
                units::count(io.temp_files, "file", "files")
            ),
            Level::Calm,
        ));
        lines.push((
            format!("Deadlocks{since}"),
            units::grouped(io.deadlocks),
            if io.deadlocks > 0 {
                Level::Warn
            } else {
                Level::Calm
            },
        ));
        lines
    }
}

const COUNT: f32 = 80.;
const SHARE: f32 = 150.;

fn statement_row(
    index: usize,
    title: String,
    note: String,
    (calls, mean): (String, String),
    (share, fill): (f64, f64),
    palette: &Palette,
) -> gpui::Stateful<Div> {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "a bar's width in points, between 2 and 90"
    )]
    let bar = (fill.clamp(0.0, 1.0) * 90.0).max(2.0) as f32;
    div()
        .id(SharedString::from(format!("statement-{index}")))
        .px(px(S4))
        .py(px(S2))
        .flex()
        .items_center()
        .gap(px(S3))
        .border_t_1()
        .border_color(rgb(palette.line))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(div().mono().truncate().child(title))
                .child(
                    div()
                        .small()
                        .truncate()
                        .text_color(rgb(palette.muted))
                        .child(note),
                ),
        )
        .child(
            div()
                .w(px(COUNT))
                .flex()
                .justify_end()
                .mono()
                .tabular()
                .child(calls),
        )
        .child(
            div()
                .w(px(COUNT))
                .flex()
                .justify_end()
                .mono()
                .tabular()
                .child(mean),
        )
        .child(
            div()
                .w(px(SHARE))
                .flex()
                .items_center()
                .gap(px(S2))
                .child(
                    div()
                        .w(px(bar))
                        .h(px(8.))
                        .rounded(px(3.))
                        .bg(rgb(palette.accent)),
                )
                .child(
                    div()
                        .mono()
                        .tabular()
                        .child(units::percent(share_f32(share))),
                ),
        )
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "a share between 0 and 1, shown to one decimal place"
)]
const fn share_f32(share: f64) -> f32 {
    share as f32
}

fn rows_each(rows: u64, calls: u64) -> String {
    match rows.checked_div(calls).unwrap_or(0) {
        1 => "1 row".to_owned(),
        n => format!("{} rows", units::grouped(n)),
    }
}

/// Milliseconds the way the board writes them: "2.84 s", "31 ms", "0.9 ms".
fn ms(value: f64) -> String {
    if value >= 1_000.0 {
        format!("{:.2} s", value / 1_000.0)
    } else if value >= 10.0 {
        format!("{value:.0} ms")
    } else {
        format!("{value:.1} ms")
    }
}

/// A statement on one line.
fn one_line(query: &str) -> String {
    query.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What `pg_stat_io` calls a kind of process, as people say it.
fn kind_words(kind: &str) -> String {
    match kind {
        "client backend" => "Queries".to_owned(),
        "autovacuum worker" => "Autovacuum".to_owned(),
        "background worker" => "Parallel and background workers".to_owned(),
        "checkpointer" => "The checkpointer".to_owned(),
        other => {
            let mut words = other.to_owned();
            if let Some(first) = words.get_mut(..1) {
                first.make_ascii_uppercase();
            }
            words
        }
    }
}

/// The tables worth a line: the oldest to freeze (one always, two if
/// both are past half the limit), then the most dead rows.
fn vacuum_rows(
    tables: &[sequelizer_engine::health::TableHealth],
    facts: VacuumFacts,
) -> Vec<VacuumRow> {
    let freeze_max = facts.freeze_max.max(1);
    let mut by_age: Vec<_> = tables.iter().collect();
    by_age.sort_by_key(|t| std::cmp::Reverse(t.age));
    let freeze = by_age
        .iter()
        .enumerate()
        .filter(|(i, t)| *i == 0 || t.age > freeze_max / 2)
        .take(2)
        .map(|(_, t)| VacuumRow {
            table: format!("{}.{}", t.schema, t.table),
            what: if t.age > freeze_max {
                "transaction ID age: past autovacuum_freeze_max_age, writes stop near 2.1 B"
                    .to_owned()
            } else {
                "transaction ID age; writes stop near 2.1 B".to_owned()
            },
            value: ages(t.age),
            fill: fraction(f64_of(t.age) / WRAPAROUND),
            level: if t.age > freeze_max {
                Level::Alarm
            } else if t.age * 4 > freeze_max * 3 {
                Level::Warn
            } else {
                Level::Calm
            },
        });
    let limit = facts.scale * 100.0;
    let mut by_dead: Vec<_> = tables
        .iter()
        .filter(|t| t.live + t.dead >= 1_000)
        .map(|t| (t, f64_of(t.dead) * 100.0 / f64_of(t.live + t.dead)))
        .filter(|(_, pct)| *pct >= 1.0)
        .collect();
    by_dead.sort_by(|a, b| b.1.total_cmp(&a.1));
    let dead = by_dead.into_iter().take(4).map(|(t, pct)| {
        let recent = t.vacuumed.filter(|d| d.as_secs() < 15 * 60);
        VacuumRow {
            table: format!("{}.{}", t.schema, t.table),
            what: match recent {
                Some(ago) => format!("dead rows, but vacuumed {} ago", held_for(ago)),
                None => format!("dead rows; autovacuum waits for {limit:.0} %"),
            },
            value: format!("{pct:.1} %"),
            fill: fraction(pct / (limit * 1.25).max(1.0)),
            level: if recent.is_some() {
                Level::Calm
            } else if pct >= limit {
                Level::Warn
            } else {
                Level::Calm
            },
        }
    });
    freeze.chain(dead).collect()
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "a bar's fill between 0 and 1"
)]
const fn fraction(value: f64) -> f32 {
    value.clamp(0.0, 1.0) as f32
}

#[expect(
    clippy::cast_precision_loss,
    reason = "counts shown as ratios; the 16th digit can't be seen"
)]
const fn f64_of(n: u64) -> f64 {
    n as f64
}

/// "1.41 B", "412 M", "4,100".
fn ages(age: u64) -> String {
    match age {
        1_000_000_000.. => format!("{:.2} B", f64_of(age) / 1e9),
        1_000_000.. => format!("{} M", age / 1_000_000),
        _ => units::grouped(age),
    }
}

fn vacuum_card(
    tables: &[sequelizer_engine::health::TableHealth],
    facts: VacuumFacts,
    palette: &Palette,
) -> Div {
    let rows = vacuum_rows(tables, facts);
    if rows.is_empty() {
        return lines(
            &[(
                "No table has rows to vacuum or freeze yet.".to_owned(),
                String::new(),
                Level::Calm,
            )],
            palette,
        );
    }
    div()
        .flex()
        .flex_col()
        .children(rows.into_iter().map(|row| {
            let (bar, ink) = match row.level {
                Level::Alarm => (palette.danger, palette.danger),
                Level::Warn => (palette.warning, palette.warning),
                Level::Calm => (palette.accent, palette.work_text),
            };
            div()
                .px(px(S4))
                .py(px(S2))
                .flex()
                .items_center()
                .gap(px(S3))
                .border_t_1()
                .border_color(rgb(palette.line))
                .child(
                    div()
                        .w(px(130.))
                        .flex_none()
                        .mono()
                        .truncate()
                        .child(row.table),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(S1))
                        .child(
                            div().h(px(6.)).rounded(px(3.)).bg(rgb(palette.chip)).child(
                                div()
                                    .h_full()
                                    .rounded(px(3.))
                                    .bg(rgb(bar))
                                    .w(gpui::relative(row.fill)),
                            ),
                        )
                        .child(div().small().text_color(rgb(palette.muted)).child(row.what)),
                )
                .child(
                    div()
                        .w(px(70.))
                        .flex()
                        .justify_end()
                        .mono()
                        .tabular()
                        .text_color(rgb(ink))
                        .when(row.level != Level::Calm, crate::theme::ty::Type::semibold)
                        .child(row.value),
                )
        }))
}

fn lines(lines: &[Line], palette: &Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .children(lines.iter().map(|(what, value, level)| {
            let ink = match level {
                Level::Alarm => palette.danger,
                Level::Warn => palette.warning,
                Level::Calm => palette.work_text,
            };
            div()
                .px(px(S4))
                .py(px(S2))
                .flex()
                .items_center()
                .gap(px(S3))
                .border_t_1()
                .border_color(rgb(palette.line))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .body()
                        .when(value.is_empty(), |d| d.text_color(rgb(palette.muted)))
                        .child(what.clone()),
                )
                .child(
                    div()
                        .mono()
                        .tabular()
                        .text_color(rgb(ink))
                        .when(*level != Level::Calm, crate::theme::ty::Type::semibold)
                        .child(value.clone()),
                )
        }))
}

fn side_card(title: &'static str, body: Div, palette: &Palette) -> Div {
    crate::shell::table::card(palette)
        .flex()
        .flex_col()
        .child(div().px(px(S4)).py(px(S3)).body().semibold().child(title))
        .child(body)
}

fn install_card(
    title: &'static str,
    why: &'static str,
    sql: &'static str,
    palette: &Palette,
) -> Div {
    crate::shell::table::card(palette)
        .debug_selector(|| "admin-statements".to_owned())
        .p(px(S4))
        .flex()
        .flex_col()
        .gap(px(S3))
        .child(div().body().semibold().child(title))
        .child(div().body().text_color(rgb(palette.muted)).child(why))
        .child(
            div()
                .p(px(S3))
                .rounded(px(RADIUS))
                .bg(rgb(palette.stripe))
                .mono()
                .child(sql),
        )
}

/// The statement statistics need the server to load the module at start.
fn not_loaded_card(palette: &Palette) -> AnyElement {
    const SQL: &str = "-- postgresql.conf, added to what is there (restart needed)\n\
                       shared_preload_libraries = 'pg_stat_statements'\n\
                       -- then, in this database\n\
                       CREATE EXTENSION pg_stat_statements;";
    install_card(
        "Statement statistics aren't on for this server",
        "pg_stat_statements ships with PostgreSQL but loads only when the server starts: add it \
         to shared_preload_libraries, restart the server (not from a GUI), then create it in \
         this database. Its cost is typically a few percent of CPU. Vacuum, replication and \
         reads still work meanwhile.",
        SQL,
        palette,
    )
    .child(
        div()
            .flex()
            .child(copy_button("health-preload-copy", SQL, palette)),
    )
    .into_any_element()
}

fn copy_button(id: &'static str, sql: &'static str, palette: &Palette) -> gpui::Stateful<Div> {
    Button::new(id, "Copy SQL")
        .kind(Kind::Quiet)
        .small()
        .render(palette)
        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(sql.to_owned())))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use sequelizer_engine::health::TableHealth;

    use super::*;

    fn table(name: &str, age: u64, live: u64, dead: u64, vacuumed: Option<u64>) -> TableHealth {
        TableHealth {
            schema: "public".into(),
            table: name.into(),
            age,
            live,
            dead,
            vacuumed: vacuumed.map(Duration::from_secs),
            vacuums: 0,
        }
    }

    #[test]
    fn the_oldest_table_and_the_most_dead_rows_are_listed() {
        let facts = VacuumFacts {
            freeze_max: 200_000_000,
            scale: 0.2,
            threshold: 50,
        };
        let rows = vacuum_rows(
            &[
                table("events", 1_410_233_901, 900_000, 900, None),
                table("order_events", 412_000_000, 790_000, 210_000, Some(86_400)),
                table("carts", 1_000, 66_000, 34_000, Some(240)),
                table("orders", 188_000_000, 98_100, 1_900, None),
            ],
            facts,
        );
        let got: Vec<(&str, &str, Level)> = rows
            .iter()
            .map(|r| (r.table.as_str(), r.value.as_str(), r.level))
            .collect();
        assert_eq!(
            got,
            [
                ("public.events", "1.41 B", Level::Alarm),
                ("public.order_events", "412 M", Level::Alarm),
                ("public.carts", "34.0 %", Level::Calm),
                ("public.order_events", "21.0 %", Level::Warn),
                ("public.orders", "1.9 %", Level::Calm),
            ]
        );
        assert_eq!(rows[2].what, "dead rows, but vacuumed 4 m 0 s ago");
    }

    #[test]
    fn times_and_counts_read_as_the_board_writes_them() {
        assert_eq!(ms(2_840.0), "2.84 s");
        assert_eq!(ms(31.2), "31 ms");
        assert_eq!(ms(0.9), "0.9 ms");
        assert_eq!(rows_each(10, 4), "2 rows");
        assert_eq!(rows_each(3, 3), "1 row");
        assert_eq!(rows_each(10, 0), "0 rows");
        assert_eq!(kind_words("client backend"), "Queries");
        assert_eq!(kind_words("walsender"), "Walsender");
        assert_eq!(one_line("SELECT 1\n  FROM t"), "SELECT 1 FROM t");
    }
}
