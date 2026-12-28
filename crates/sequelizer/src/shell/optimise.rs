//! Optimise: what is worth changing on this server, from its own
//! statistics and plans; each change tried where nothing depends on it,
//! run by the person in Query, and followed to see that it helped. This
//! view holds the section's whole state. It reads when it is opened and
//! on Refresh, through the session Questions reads with, and changes
//! nothing: a trial is rolled back, and the SQL for the real thing is
//! opened for the person to run.

pub(super) mod check;
mod dev;
mod done;
mod finding;
mod given;
mod ground;
mod list;
pub(super) mod page;
mod rewrite;
mod side;
mod trial;
pub(super) mod window;

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, KeyBinding,
    ParentElement, Render, SharedString, Styled, Subscription, Task, Window, actions, div,
    prelude::*, px, rgb,
};
use sequelizer_context::Catalog;
use sequelizer_engine::Dialect;
use sequelizer_engine::health::Statement;
use sequelizer_engine::health::{Statements, baseline, keep_now, stale};
use sequelizer_engine::optimise::{Day, Facts, Finding, Made, by_day, findings, time_said};
use sequelizer_store::{Aside, SavedConnection, Store};

use self::check::CheckView;
use self::rewrite::Rewrite;
use self::trial::{Outcome, Trying};
use super::assistant::{Place, Slow};
use super::questions::Faster;
use super::questions::reader::Reader;
use crate::ai_switch;
use crate::db::Connection;
use crate::editor::Source;
use crate::field::TextField;
use crate::local::Local;
use crate::theme;
use crate::theme::size::{LIST, TOOLBAR};
use crate::theme::ty::Type as _;

actions!(optimise, [Close]);

const CONTEXT: &str = "Optimise";
const DAY: i64 = 86_400;
/// The statements looked into: past the first few dozen, none takes
/// enough of the day.
const LOOKED_INTO: usize = 40;

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Close, Some("Optimise > TextField")),
        KeyBinding::new("escape", Close, Some(CONTEXT)),
    ]);
}

/// What the window does for Optimise.
pub(in crate::shell) enum OptimiseEvent {
    /// This SQL in a query tab, for the person to run.
    Open(Box<ForQuery>),
    /// A new conversation, about this SQL.
    Ask(SharedString, String),
    /// This finding's query was written another way that gives the same
    /// rows, sooner.
    Faster(Box<str>),
    /// That question asks it the faster way from here on; the line its
    /// versions show.
    Use(Box<Faster>, Box<str>, String),
    /// A trial ran on this connection: kept in the audit log.
    Tried {
        on: Option<Box<SavedConnection>>,
        sql: String,
        outcome: String,
    },
}

/// SQL opened in Query from a finding.
#[derive(Debug, Clone)]
pub(in crate::shell) struct ForQuery {
    pub sql: String,
    pub title: SharedString,
    /// Said under the editor before it is run.
    pub note: SharedString,
    /// The table it changes: whose it is decides who may run it.
    pub table: Option<Box<str>>,
    /// The change it makes, noted once it has run; none for a query.
    pub makes: Option<Made>,
    /// The finding whose query it writes another way.
    pub rewrites: Option<String>,
}

/// Which page is shown.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum Page {
    #[default]
    ToDo,
    Done,
    Aside,
    Check,
    /// A conversation's slow answer.
    Answer,
    Finding(String),
}

/// Whether the server counts its statements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Counts {
    Yes,
    NotLoaded,
    NotCreated,
}

/// What the last read found.
struct Found {
    facts: Facts,
    findings: Vec<Finding>,
    counts: Counts,
    /// Runs the server had no room to count by statement.
    missed: u64,
}

#[derive(Default)]
enum Got {
    #[default]
    Nothing,
    Failed(SharedString),
    Found(Box<Found>),
}

/// A finding's reason for being set aside, being typed.
struct SettingAside {
    key: String,
    field: Entity<TextField>,
    _events: Subscription,
}

pub(in crate::shell) struct Optimise {
    focus: FocusHandle,
    reader: Entity<Reader>,
    /// Where the window is, and which environments its database has, in
    /// pipeline order.
    place: Option<Place>,
    siblings: Rc<[SavedConnection]>,
    /// The server and login, as Health's readings name them.
    server: Option<Box<str>>,
    catalog: Arc<Catalog>,
    list_open: bool,
    /// Room over the page for the window's bar, which says where it was
    /// opened from: set as the window is drawn.
    room: f32,
    page: Page,
    got: Got,
    reading: Option<Task<()>>,
    read_at: Option<Instant>,
    /// Shown without the server counting its statements.
    without: bool,
    aside: Vec<Aside>,
    /// Changes made, newest first, with their query's readings.
    made: Vec<Followed>,
    /// Findings of queries asked about, with what they came from.
    asked: Vec<(Finding, Facts)>,
    check: Entity<CheckView>,
    /// The slow answer a conversation led here with, while it is shown.
    answer: Option<Answer>,
    answer_check: Entity<CheckView>,
    trying: Option<Trying>,
    outcomes: Vec<(String, Outcome)>,
    rewrites: Vec<(String, Rewrite)>,
    setting_aside: Option<SettingAside>,
    /// What a query's parameters stand for, being asked, and as said.
    asking: Option<given::Asking>,
    given: Vec<(String, given::Given)>,
    /// `SEQUELIZER_DEV_OPTIMISE`'s steps still to take, the next last.
    dev: Vec<String>,
    _check_events: [Subscription; 2],
}

/// A conversation's slow answer.
struct Answer {
    slow: Slow,
    /// What would make it faster, once looked into. Its own: the server's
    /// statistics may list the same for another query.
    found: Option<Rc<(Finding, Facts)>>,
}

impl Answer {
    fn said(&self) -> String {
        let took = time_said(self.slow.ms());
        format!("Asked in a conversation. It took {took}.")
    }

    fn is(&self, key: &str) -> bool {
        self.found
            .as_ref()
            .is_some_and(|found| found.0.key() == key)
    }
}

/// A change made, and what its query took since the first reading kept.
struct Followed {
    made: Made,
    readings: Vec<(i64, u64, f64)>,
    /// This Mac's offset from UTC, for its days.
    offset: i64,
}

impl Followed {
    fn days(&self) -> Vec<Day> {
        by_day(&self.readings, self.offset)
    }
}

impl EventEmitter<OptimiseEvent> for Optimise {}

impl Focusable for Optimise {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

/// What a person decided, read from the store.
type Decided = (Vec<Aside>, Vec<Followed>);

fn decided(store: &Store, server: &str) -> Decided {
    let offset = store.local_offset().unwrap_or(0);
    let made = store.changes_made(server).unwrap_or_default();
    let made = made.into_iter().map(|made| {
        let readings = made
            .query
            .and_then(|id| store.statement_readings(server, id).ok());
        Followed {
            readings: readings.unwrap_or_default(),
            made,
            offset,
        }
    });
    let made = made.collect();
    (store.set_aside(server).unwrap_or_default(), made)
}

impl Optimise {
    /// Whether there is something to show yet.
    pub(super) const fn is_read(&self) -> bool {
        self.place.is_none() || !matches!(self.got, Got::Nothing)
    }

    pub(super) fn new(reader: Entity<Reader>, window: &Window, cx: &mut Context<Self>) -> Self {
        // An entity handle is a cheap reference.
        let through = reader.clone();
        let check = cx.new(|cx| CheckView::new(through, true, cx));
        let events = cx.subscribe_in(&check, window, |view, _, event, _, cx| {
            let check::CheckEvent::Look(found) = event;
            // The page's own copy: the check may be asked again.
            view.show_checked(found.as_ref().clone(), cx);
        });
        let through = reader.clone(); // a cheap reference
        let answer_check = cx.new(|cx| CheckView::straight(through, cx));
        let answered = cx.subscribe_in(&answer_check, window, |view, _, event, _, cx| {
            let check::CheckEvent::Look(found) = event;
            view.show_answers(found, cx);
        });
        Self {
            focus: cx.focus_handle(),
            reader,
            place: None,
            siblings: Rc::default(),
            server: None,
            catalog: Arc::default(),
            list_open: true,
            room: 0.,
            page: Page::default(),
            got: Got::default(),
            reading: None,
            read_at: None,
            without: false,
            aside: Vec::new(),
            made: Vec::new(),
            asked: Vec::new(),
            check,
            answer: None,
            answer_check,
            trying: None,
            outcomes: Vec::new(),
            rewrites: Vec::new(),
            setting_aside: None,
            asking: None,
            given: Vec::new(),
            dev: dev::steps(),
            _check_events: [events, answered],
        }
    }

    // ---- What the window tells it ----

    /// Whose SQL the server speaks.
    fn dialect(&self) -> Dialect {
        self.place.as_ref().map_or(Dialect::Postgres, |place| {
            place.connection.capabilities().dialect
        })
    }

    /// The window is on this database: what was found on another goes.
    pub(super) fn set_place(&mut self, place: Place, server: Box<str>, cx: &mut Context<Self>) {
        if self.server.as_ref() != Some(&server) {
            self.server = Some(server);
            self.got = Got::Nothing;
            self.reading = None;
            self.page = Page::ToDo;
            self.trying = None;
            self.asked.clear();
            self.outcomes.clear();
            self.rewrites.clear();
            self.given.clear();
            self.asking = None;
        }
        self.place = Some(place);
        cx.notify();
    }

    pub(super) fn set_siblings(&mut self, siblings: Rc<[SavedConnection]>, cx: &mut Context<Self>) {
        self.siblings = siblings;
        cx.notify();
    }

    pub(super) fn set_source(&mut self, source: Source, cx: &mut Context<Self>) {
        self.catalog = Arc::clone(&source.catalog);
        self.check
            .update(cx, |check, cx| check.set_source(source, cx));
    }

    /// Leaves room over the page for the window's bar, or takes it back.
    pub(super) const fn leave_room(&mut self, barred: bool) {
        self.room = if barred { TOOLBAR } else { 0. };
    }

    /// ⌘B hides or shows the list beside the rail.
    pub(super) fn set_list(&mut self, open: bool, cx: &mut Context<Self>) {
        self.list_open = open;
        cx.notify();
    }

    fn ai_on(&self, cx: &App) -> bool {
        let saved = self.place.as_ref().and_then(|place| place.saved.as_ref());
        ai_switch::on(saved.map(|saved| saved.id), cx)
    }

    /// "Production", or the database where it has no environment.
    fn here(&self) -> SharedString {
        let Some(place) = &self.place else {
            return "this server".into();
        };
        let named = place.environment.as_ref().map(|e| e.name.to_string());
        named.unwrap_or_else(|| place.database.to_string()).into()
    }

    // ---- Reading ----

    /// Opened: read, unless it was in the last hour. A server that didn't
    /// count its queries then may have been told to since, so that is
    /// looked at each time.
    pub(super) fn read_if_old(&mut self, cx: &mut Context<Self>) {
        let fresh = self
            .read_at
            .is_some_and(|at| at.elapsed().as_secs() < 3_600);
        let counted = self
            .found()
            .is_some_and(|found| found.counts == Counts::Yes);
        if self.reading.is_none() && !(fresh && counted) {
            self.read(cx);
        }
    }

    pub(super) fn read(&mut self, cx: &mut Context<Self>) {
        let Some(server) = self.server.clone() else {
            return;
        };
        self.reading = Some(cx.spawn(async move |view, cx| {
            let reader = view.read_with(cx, |view, _| view.reader.downgrade());
            let Ok(reader) = reader else {
                return;
            };
            let found = match Reader::open(&reader, cx).await {
                Ok(connection) => look(&connection, server, cx).await,
                Err(why) => Err(why),
            };
            view.update(cx, |view, cx| {
                view.reading = None;
                view.read_at = Some(Instant::now());
                match found {
                    Ok((found, (aside, made))) => {
                        view.got = Got::Found(Box::new(found));
                        view.aside = aside;
                        view.made = made;
                    }
                    Err(why) => view.got = Got::Failed(why),
                }
                cx.notify();
            })
            // The window closed meanwhile.
            .ok();
        }));
        cx.notify();
    }

    /// Runs `job` on the store for this server, then reads what was
    /// decided again.
    fn decide(
        &self,
        job: impl FnOnce(&mut Store, &str) -> sequelizer_store::Result<()> + Send + 'static,
        cx: &Context<Self>,
    ) {
        let Some(server) = self.server.clone() else {
            return;
        };
        let asking = cx.global::<Local>().ask(move |store| {
            // One that can't be kept is still listed as it was.
            let done = job(store, &server);
            store.noted(done);
            decided(store, &server)
        });
        cx.spawn(async move |view, cx| {
            if let Some((aside, made)) = asking.await {
                view.update(cx, |view, cx| {
                    view.aside = aside;
                    view.made = made;
                    cx.notify();
                })
                // The window closed meanwhile.
                .ok();
            }
        })
        .detach();
    }

    // ---- What was found ----

    fn found(&self) -> Option<&Found> {
        match &self.got {
            Got::Found(found) => Some(found),
            Got::Nothing | Got::Failed(_) => None,
        }
    }

    /// A finding set aside stays so until it is worth twice as much.
    fn is_aside(&self, finding: &Finding) -> bool {
        let key = finding.key();
        let aside = self.aside.iter().find(|aside| *aside.key == key);
        aside.is_some_and(|aside| finding.saves_ms <= (aside.saves_ms * 2.).max(60_000.))
    }

    /// How many changes would make the server faster, and the share of its
    /// work they save; `None` before it was read.
    pub(super) fn offers(&self) -> Option<(usize, f64)> {
        let busy = self.found()?.facts.busy_a_day();
        let saving = self.to_do().map(|finding| finding.saves_ms);
        let (count, saves) = saving
            .filter(|saves| *saves > 0.)
            .fold((0, 0.), |(count, sum), saves| (count + 1, sum + saves));
        Some((
            count,
            if busy > 0. {
                (saves / busy).min(1.)
            } else {
                0.
            },
        ))
    }

    /// What is left to do, most worth it first.
    fn to_do(&self) -> impl Iterator<Item = &Finding> {
        let found = self.found().map_or_default(|found| &found.findings[..]);
        found.iter().filter(|finding| !self.is_aside(finding))
    }

    /// The finding `key`, and the facts it came from.
    fn case(&self, key: &str) -> Option<(&Finding, &Facts)> {
        let answer = self.answer.as_ref().filter(|answer| answer.is(key));
        if let Some(found) = answer.and_then(|answer| answer.found.as_ref()) {
            return Some((&found.0, &found.1));
        }
        let found = self.found();
        let all = found.map_or_default(|found| &found.findings[..]);
        let listed = all.iter().find(|finding| finding.key() == key);
        listed.zip(found.map(|found| &found.facts)).or_else(|| {
            let asked = self.asked.iter().find(|(finding, _)| finding.key() == key);
            asked.map(|(finding, facts)| (finding, facts))
        })
    }

    /// Shows a page the person picked: a conversation's answer is left.
    fn show(&mut self, page: Page, cx: &mut Context<Self>) {
        let left = self.answer.take().and_then(|answer| answer.found);
        if let Some(found) = left {
            self.forget_tried(&found.0.key());
        }
        self.turn_to(page, cx);
    }

    /// What was tried or written for `key`'s query: another query of the
    /// same kind starts afresh.
    fn forget_tried(&mut self, key: &str) {
        self.outcomes.retain(|(of, _)| of != key);
        self.rewrites.retain(|(of, _)| of != key);
        self.given.retain(|(of, _)| of != key);
    }

    /// Looks into a conversation's slow answer.
    pub(super) fn look_at(&mut self, slow: Slow, cx: &mut Context<Self>) {
        self.show(Page::Answer, cx);
        self.answer_check
            .update(cx, |check, cx| check.ask(&slow.sql, Some(slow.ms()), cx));
        self.answer = Some(Answer { slow, found: None });
    }

    /// What would make the answer faster, shown.
    fn show_answers(&mut self, found: &Rc<(Finding, Facts)>, cx: &mut Context<Self>) {
        // Left meanwhile.
        let Some(answer) = &mut self.answer else {
            return;
        };
        answer.found = Some(Rc::clone(found));
        let key = found.0.key();
        self.forget_tried(&key);
        self.turn_to(Page::Finding(key), cx);
    }

    /// The answer's query and a faster one, once both gave the same rows.
    pub(super) fn faster(&self) -> Option<(&str, &str)> {
        let answer = self.answer.as_ref()?;
        let key = answer.found.as_ref()?.0.key();
        let rewrite = self.rewrite(&key).filter(|rewrite| rewrite.is_faster())?;
        Some((&*answer.slow.sql, &*rewrite.sql))
    }

    fn turn_to(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        self.setting_aside = None;
        self.asking = None;
        cx.notify();
    }

    /// Shows a finding of a query asked about, here or in Query.
    pub(super) fn show_checked(&mut self, found: (Finding, Facts), cx: &mut Context<Self>) {
        let key = found.0.key();
        // Tried or written another way for another query of the same kind.
        self.asked.retain(|(finding, _)| finding.key() != key);
        self.forget_tried(&key);
        if self
            .found()
            .is_some_and(|f| f.findings.iter().any(|f| f.key() == key))
        {
            self.show(Page::Finding(key), cx);
            return;
        }
        self.asked.push(found);
        self.show(Page::Finding(key), cx);
    }

    /// Back to where a tab's SQL came from.
    pub(super) fn show_finding(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.case(key).is_some() {
            // The answer it is of, if it is one, stays.
            self.turn_to(Page::Finding(key.to_owned()), cx);
        } else {
            self.show(Page::Done, cx);
        }
    }

    /// A change was made: noted, and its query's time read now, to be
    /// held against what it takes from here on.
    pub(super) fn made(&mut self, made: Made, cx: &mut Context<Self>) {
        self.decide(
            move |store, server| store.note_change_made(server, &made),
            cx,
        );
        self.page = Page::Done;
        self.read(cx);
    }

    fn close(&mut self, _: &Close, window: &mut Window, cx: &mut Context<Self>) {
        if self.setting_aside.take().is_none() && matches!(self.page, Page::Finding(_)) {
            self.page = Page::ToDo;
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// What is found and how many, for tests.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn titles(&self) -> Vec<String> {
        self.to_do().map(Finding::title).collect()
    }

    /// Where the first query that hides its column is listed, and its key.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn hiding(&self) -> Option<(usize, String)> {
        let mut listed = self.to_do().enumerate();
        let hides = |finding: &Finding| {
            matches!(
                finding.what,
                sequelizer_engine::optimise::What::Hidden { .. }
            )
        };
        let (at, finding) = listed.find(|(_, finding)| hides(finding))?;
        Some((at, finding.key()))
    }

    /// Whether an index is being tried, on a connection of its own.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn trying_there(&self) -> bool {
        self.trying.as_ref().is_some_and(Trying::is_open)
    }

    /// Whether the last trial helped, once there is one.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn tried(&self) -> Option<bool> {
        let (_, outcome) = self.outcomes.last()?;
        Some(outcome.helped())
    }

    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn counts_queries(&self) -> bool {
        self.found()
            .is_some_and(|found| found.counts == Counts::Yes)
    }

    /// Whether nothing is being read, tried or compared.
    pub(super) fn idle(&self, cx: &App) -> bool {
        let comparing = |rewrite: &Rewrite| {
            matches!(
                rewrite.stage,
                rewrite::Stage::Writing | rewrite::Stage::Comparing(_)
            )
        };
        let reads = self.reading.is_some() || self.found().is_none();
        let looking = matches!(self.page, Page::Answer) && self.answer_check.read(cx).is_asking();
        !reads
            && !looking
            && self.trying.is_none()
            && !self.rewrites.iter().any(|(_, r)| comparing(r))
    }

    /// How many were made and set aside, for tests.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn counts(&self) -> (usize, usize) {
        (self.made.len(), self.aside.len())
    }
}

/// Reads the server's statistics, the week up to now where a reading that
/// old is kept, and works out what they add up to.
async fn look(
    connection: &Connection,
    server: Box<str>,
    cx: &gpui::AsyncApp,
) -> Result<(Found, Decided), SharedString> {
    let said = |error: crate::db::Error| SharedString::from(error.to_string());
    let health = connection.health().await.map_err(said)?;
    let at = health.at;
    let (counts, totals) = match health.statements {
        Statements::Ready(totals) => (Counts::Yes, Some(totals)),
        Statements::NotLoaded => (Counts::NotLoaded, None),
        Statements::NotCreated { .. } => (Counts::NotCreated, None),
    };
    let missed = totals.as_ref().map_or(0, |totals| totals.missed);
    let reading = totals.as_ref().map(|totals| totals.reading(at));
    let asking = cx.update(|cx| {
        cx.global::<Local>().ask(move |store| {
            let mut taken = store.health_readings(&server).unwrap_or_default();
            // The week, or as much of it as was kept.
            let from = baseline(&taken, at, 7 * DAY)
                .or_else(|| taken.iter().copied().filter(|t| at - t >= DAY).min());
            let from = from.and_then(|t| store.health_reading(&server, t).ok().flatten());
            if let Some(reading) = reading.filter(|_| keep_now(&taken, at)) {
                taken.push(reading.taken);
                let stale = stale(&taken, at);
                // One that can't be kept leaves the spans as they were.
                store.keep_health_reading(&server, &reading, &stale).ok();
            }
            (from, decided(store, &server))
        })
    });
    let (from, decided) = asking.await.unwrap_or_default();
    let since = totals
        .as_ref()
        .zip(from.as_ref())
        .and_then(|(totals, from)| totals.since(from).map(|since| (since, at - from.taken)));
    let (statements, span, busy) = match (since, totals) {
        (Some((since, span)), _) => (since.statements, span, since.all.total_ms),
        (None, Some(totals)) => {
            // Never reset, as far as the server says: called a day's.
            let span = totals.reset.map_or(DAY, |reset| at - reset);
            (totals.statements, span, totals.all.total_ms)
        }
        (None, None) => (Vec::new(), DAY, 0.),
    };
    let statements = statements.into_iter().take(LOOKED_INTO).collect();
    let facts = facts_of(connection, statements, seconds(span), busy);
    let facts = facts.await.map_err(said)?;
    let found = Found {
        findings: findings(&facts),
        facts,
        counts,
        missed,
    };
    Ok((found, decided))
}

/// What the server knows of `statements`, each laid out to be read: an app
/// sends most on one line.
async fn facts_of(
    connection: &Connection,
    statements: Vec<Statement>,
    span: f64,
    busy_ms: f64,
) -> Result<Facts, crate::db::Error> {
    let mut facts = connection.optimise(statements, span, busy_ms).await?;
    let dialect = connection.capabilities().dialect;
    for query in &mut facts.queries {
        query.sql = laid_out(dialect, &query.sql);
    }
    Ok(facts)
}

fn laid_out(dialect: Dialect, sql: &str) -> Box<str> {
    sequelizer_sql::lay_out(dialect, sql).into()
}

/// Now, in seconds since 1970.
pub(super) fn now() -> i64 {
    let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    since.map_or(0, |since| i64::try_from(since.as_secs()).unwrap_or(0))
}

/// Seconds, for the arithmetic of an estimate.
fn seconds(whole: i64) -> f64 {
    let whole = u64::try_from(whole).unwrap_or(0);
    std::time::Duration::from_secs(whole).as_secs_f64()
}

impl Render for Optimise {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.dev_step(window, cx);
        self.focus_asked(window, cx);
        let palette = theme::palette(cx);
        let page = match &self.page {
            Page::ToDo => self.to_do_page(palette, cx),
            Page::Done => self.done_page(palette, cx),
            Page::Aside => self.aside_page(palette, cx),
            Page::Check => self.check_page(palette),
            Page::Answer => self.answer_page(palette),
            Page::Finding(key) => self.finding_page(key, palette, cx),
        };
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::close))
            .size_full()
            .flex()
            .body()
            .text_color(rgb(palette.work_text))
            .bg(rgb(palette.page))
            .when(self.list_open, |d| {
                d.child(
                    div()
                        .w(px(LIST))
                        .flex_none()
                        .h_full()
                        .bg(rgb(palette.tree))
                        .border_r_1()
                        .border_color(rgb(palette.line))
                        .child(self.sections(palette, cx)),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .pt(px(self.room))
                    .child(page),
            )
    }
}
