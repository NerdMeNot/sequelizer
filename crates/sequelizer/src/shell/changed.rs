//! What changed in the database's structure since it was read last: the
//! page (a tab of Explorer's), and the state it shares with the list, which
//! marks what is new and says how many things changed. Nobody is moved
//! here: the list's foot, ⌘K and the View menu open it.
//!
//! The structure is looked at again on Refresh, when the person comes back
//! to the window (one row that says whether anything changed; the rest is
//! read only if it did), and once a CREATE, ALTER or DROP run here is in.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui::{
    App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, ParentElement,
    Render, SharedString, Styled, Subscription, Window, div, prelude::*, px, rgb,
};
use sequelizer_context::fits::UnknownCode;
use sequelizer_context::{Catalog, Name, Shift, Table, Told, What};
use sequelizer_engine::{Dialect, ObjectKind};
use sequelizer_store::{Scope, Unseen};

use super::meaning::Meaning;
use super::{Link, ObjectTab, Shell, Shown};
use crate::ai_switch;
use crate::assets::Icon;
use crate::db::Connection;
use crate::local::Local;
use crate::motion::Refresh;
use crate::theme::size::{ICON, PAGE, RADIUS_LARGE, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, icon, segmented};
use crate::units;

/// Coming back to the window looks at the structure at most this often.
const EVERY: Duration = Duration::from_secs(30);
/// A schema's tables named before "and 4 more".
const NAMED: usize = 5;
/// The mark's column, before a line's words.
const MARK: f32 = 18.;

/// When the structure is looked at again.
#[derive(Debug, Default)]
pub(super) struct Look {
    /// What the server said of the structure last read.
    fingerprint: Option<Box<str>>,
    at: Option<Instant>,
    /// A statement here changed it: read once nothing is running and no
    /// transaction is open.
    owed: bool,
}

impl Look {
    /// The structure was read.
    pub fn read(&mut self, fingerprint: &str) {
        self.fingerprint = Some(fingerprint.into());
        self.at = Some(Instant::now());
    }

    pub const fn owe(&mut self) {
        self.owed = true;
    }

    /// As if it had been a while.
    #[cfg(test)]
    #[cfg(feature = "server-tests")]
    pub(super) fn age(&mut self) {
        self.at = Instant::now().checked_sub(EVERY);
    }
}

/// One line of the page, with what is beside it worked out as it is read.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Line {
    told: Told,
    /// "6 columns, 412 rows", "bigint".
    beside: Box<str>,
}

/// What changed, as it is drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Said {
    since: Option<SystemTime>,
    lines: Vec<Line>,
    /// Tables that are new, for the list's marks.
    new: BTreeSet<Name>,
}

impl Said {
    pub fn of(unseen: Unseen, now: &Catalog, home: &str) -> Self {
        let lines = sequelizer_context::told(&unseen.shifts, now, home)
            .into_iter()
            .map(|told| Line {
                beside: beside(&told, now).into(),
                told,
            })
            .collect();
        let new = unseen
            .shifts
            .into_iter()
            .filter(|shift| shift.what == What::TableAdded)
            .map(|shift| shift.table)
            .collect();
        Self {
            since: unseen.since,
            lines,
            new,
        }
    }

    /// Each new column, and the tables that are new or have one.
    fn added(&self) -> impl Iterator<Item = (&Name, Option<&str>)> {
        let new = self.new.iter().map(|table| (table, None));
        let columns = self.lines.iter().filter_map(|line| match &line.told {
            Told::Shift(Shift {
                table,
                what: What::ColumnAdded(column),
            }) => Some((table, Some(&**column))),
            _ => None,
        });
        new.chain(columns)
    }
}

/// What changed in the window's database: one state, which the list and
/// the page draw.
#[derive(Debug, Default)]
pub(super) struct Changed {
    said: Option<Said>,
    /// The person has opened the page since.
    seen: bool,
    /// The share of rows each new column is empty in.
    empty: BTreeMap<(Name, Box<str>), f64>,
    /// Tables described from here: not offered twice.
    described: BTreeSet<Name>,
    /// Describe what is new without being asked each time.
    pub(super) by_itself: bool,
    read_at: SharedString,
}

impl Changed {
    pub fn is_new(&self, schema: &str, table: &str) -> bool {
        self.said.as_ref().is_some_and(|said| {
            said.new
                .iter()
                .any(|name| *name.schema == *schema && *name.table == *table)
        })
    }

    /// "3 changes", until the page has been opened.
    pub fn unseen_words(&self) -> Option<SharedString> {
        let said = self.said.as_ref().filter(|_| !self.seen)?;
        let count = u64::try_from(said.lines.len()).unwrap_or(u64::MAX);
        (count > 0).then(|| units::count(count, "change", "changes").into())
    }

    /// New tables, and tables with a new column, that nothing is known
    /// about yet.
    fn undescribed(&self, meaning: &Meaning) -> Vec<Name> {
        let Some(said) = &self.said else {
            return Vec::new();
        };
        let is_known = |table: &Name, column: Option<&str>| {
            let facts = meaning.facts_of(table);
            facts.is_some_and(|facts| column.is_none_or(|column| facts.column(column).is_some()))
        };
        let tables: BTreeSet<&Name> = said
            .added()
            .filter(|(table, column)| !self.described.contains(*table) && !is_known(table, *column))
            .map(|(table, _)| table)
            .collect();
        // The description's own copies.
        tables.into_iter().cloned().collect()
    }
}

fn beside(told: &Told, now: &Catalog) -> String {
    let count = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
    match told {
        Told::Schema { tables, .. } => {
            let some: Vec<&str> = tables.iter().take(NAMED).map(|name| &**name).collect();
            let more = tables.len().saturating_sub(NAMED);
            let more = (more > 0).then(|| format!(" and {more} more"));
            format!(
                "{}: {}{}",
                units::count(count(tables.len()), "table", "tables"),
                some.join(", "),
                more.unwrap_or_default()
            )
        }
        Told::Shift(shift) => {
            let table = now.get(&shift.table);
            match (&shift.what, table) {
                (What::TableAdded, Some(table)) => size_of(table),
                (What::ColumnAdded(column), Some(table)) => table
                    .columns
                    .iter()
                    .find(|c| c.name == *column)
                    .map_or_else(String::new, |c| c.type_name.to_string()),
                (What::Retyped(_, was, _), _) => format!("It was {was}"),
                _ => String::new(),
            }
        }
    }
}

/// "6 columns, 412 rows".
fn size_of(table: &Table) -> String {
    let columns = u64::try_from(table.columns.len()).unwrap_or(u64::MAX);
    let columns = units::count(columns, "column", "columns");
    match table.row_estimate {
        Some(rows) => format!("{columns}, {}", units::count(rows, "row", "rows")),
        None => columns,
    }
}

/// How empty a new column is, when that is worth saying.
fn emptiness(share: f64) -> Option<&'static str> {
    const TENTHS: [&str; 9] = [
        "empty in 1 of 10 rows",
        "empty in 2 of 10 rows",
        "empty in 3 of 10 rows",
        "empty in 4 of 10 rows",
        "empty in half the rows",
        "empty in 6 of 10 rows",
        "empty in 7 of 10 rows",
        "empty in 8 of 10 rows",
        "empty in 9 of 10 rows",
    ];
    if share >= 1.0 {
        return Some("empty in every row");
    }
    if share >= 0.95 {
        return Some("empty in nearly every row");
    }
    // The nearest tenth; under one in twenty isn't worth a word.
    TENTHS
        .iter()
        .zip(1_u32..)
        .find(|(_, tenth)| (share * 10.0 - f64::from(*tenth)).abs() <= 0.5)
        .map(|(words, _)| *words)
}

/// "yesterday, 17:20", or only the time today, on this Mac's clock.
fn since_words(at: SystemTime, now: SystemTime, offset: i64) -> String {
    const DAY: i64 = 86_400;
    let local = |at: SystemTime| {
        let secs = at.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        i64::try_from(secs)
            .unwrap_or(i64::MAX)
            .saturating_add(offset)
    };
    let (at, now) = (local(at), local(now));
    let (day, today) = (at.div_euclid(DAY), now.div_euclid(DAY));
    let second = at.rem_euclid(DAY);
    let clock = format!("{:02}:{:02}", second / 3_600, (second % 3_600) / 60);
    match today - day {
        ..=0 => clock,
        1 => format!("yesterday, {clock}"),
        _ => format!("{}, {clock}", units::day_heading(day, today)),
    }
}

/// What a line's words are, and what pressing its button does.
struct Drawn {
    mark: (Icon, u32),
    title: String,
    beside: String,
    action: Option<(&'static str, ChangedEvent)>,
}

fn drawn(
    line: &Line,
    empty: &BTreeMap<(Name, Box<str>), f64>,
    dialect: Dialect,
    palette: &Palette,
) -> Drawn {
    let new = (Icon::Plus, palette.ok);
    let gone = (Icon::Close, palette.danger);
    let open = |table: &Name| Some(("Open", ChangedEvent::Open(table.clone())));
    let beside = line.beside.to_string();
    match &line.told {
        Told::Schema { name, .. } => Drawn {
            mark: new,
            title: format!("{name}, a new schema"),
            beside,
            action: Some(("Open", ChangedEvent::OpenSchema(name.clone()))),
        },
        Told::Shift(Shift { table, what }) => {
            let called = dialect.called(&table.schema, &table.table);
            match what {
                What::TableAdded => Drawn {
                    mark: new,
                    title: format!("{called}, a new table"),
                    beside,
                    action: open(table),
                },
                What::ColumnAdded(column) => {
                    // The key owns its names: a copy to look it up by.
                    let share = empty.get(&(table.clone(), column.clone()));
                    let words = share.and_then(|share| emptiness(*share));
                    Drawn {
                        mark: new,
                        title: format!("{called}.{column}, a new column"),
                        beside: words
                            .map_or_else(|| line.beside.to_string(), |w| format!("{beside}, {w}")),
                        action: open(table),
                    }
                }
                What::Retyped(column, _, now) => Drawn {
                    mark: (Icon::Alert, palette.warning),
                    title: format!("{called}.{column} is {now} now"),
                    beside,
                    action: open(table),
                },
                What::ColumnGone(column) => Drawn {
                    mark: gone,
                    title: format!("{called}.{column} is gone"),
                    beside,
                    action: open(table),
                },
                What::TableGone => Drawn {
                    mark: gone,
                    title: format!("{called} is gone"),
                    beside,
                    action: None,
                },
            }
        }
    }
}

/// A value nobody has said the meaning of.
fn drawn_code(table: &Name, code: UnknownCode, dialect: Dialect, palette: &Palette) -> Drawn {
    let called = dialect.called(&table.schema, &table.table);
    let rows = code
        .rows
        .map(|rows| format!("About {}. ", units::count(rows, "row", "rows")));
    Drawn {
        mark: (Icon::Alert, palette.warning),
        title: format!("{called}.{} has a new value, {}", code.column, code.value),
        beside: format!(
            "{}Its meaning doesn’t know about it",
            rows.unwrap_or_default()
        ),
        action: Some((
            "Say what it is",
            ChangedEvent::Say {
                table: table.clone(),
                column: code.column,
                value: code.value,
            },
        )),
    }
}

/// What the page asks the window to do.
#[derive(Debug, Clone)]
pub(super) enum ChangedEvent {
    Refresh,
    Open(Name),
    OpenSchema(Box<str>),
    Say {
        table: Name,
        column: Box<str>,
        value: Box<str>,
    },
    /// Describe what is new.
    Describe,
    /// Where the description under way is shown.
    ShowProgress,
    /// Describe new things by itself, or not.
    ByItself(bool),
}

pub(super) struct ChangedView {
    focus: FocusHandle,
    changed: Entity<Changed>,
    _changed: Subscription,
    meaning: Option<(Entity<Meaning>, Subscription)>,
    /// The saved connection: what the switch is kept for.
    connection: Option<i64>,
    /// How its tables are called.
    dialect: Dialect,
}

impl EventEmitter<ChangedEvent> for ChangedView {}

impl Focusable for ChangedView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

impl ChangedView {
    fn new(
        changed: Entity<Changed>,
        (connection, dialect): (Option<i64>, Dialect),
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            focus: cx.focus_handle(),
            _changed: cx.observe(&changed, |_, _, cx| cx.notify()),
            changed,
            meaning: None,
            connection,
            dialect,
        }
    }

    pub(super) fn set_meaning(&mut self, meaning: Entity<Meaning>, cx: &mut Context<Self>) {
        if self
            .meaning
            .as_ref()
            .is_some_and(|(had, _)| *had == meaning)
        {
            return;
        }
        let events = cx.observe(&meaning, |_, _, cx| cx.notify());
        self.meaning = Some((meaning, events));
        cx.notify();
    }

    fn head(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let changed = self.changed.read(cx);
        let since = changed.said.as_ref().and_then(|said| said.since);
        let title: SharedString = match (&changed.said, since) {
            (Some(_), Some(since)) => {
                let now = SystemTime::now();
                let offset = i64::from(jiff::Zoned::now().offset().seconds());
                format!("Changed since {}", since_words(since, now, offset)).into()
            }
            (Some(_), None) => "Changed since it was read last".into(),
            (None, _) => "Nothing has changed".into(),
        };
        div()
            .flex()
            .items_center()
            .gap(px(S2))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().heading().truncate().child(title))
                    .child(
                        div()
                            .small()
                            .tabular()
                            .text_color(rgb(palette.muted))
                            .child(changed.read_at.clone()),
                    ),
            )
            .child(
                Refresh::new("changed-refresh", "Look at the structure again")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ChangedEvent::Refresh))),
            )
            .children(self.describe_button(palette, cx))
    }

    /// Describe what's new, while something is and a model answers; how far
    /// it is while it works.
    fn describe_button(&self, palette: &Palette, cx: &Context<Self>) -> Option<impl IntoElement> {
        let meaning = self.meaning.as_ref()?.0.read(cx);
        if let Some(progress) = meaning.progress() {
            let words = format!("Describing, {} of {}", progress.done, progress.tables);
            let button = Button::new("changed-progress", words)
                .icon(Icon::Sparkle)
                .render(palette)
                .tabular()
                .on_click(cx.listener(|_, _, _, cx| cx.emit(ChangedEvent::ShowProgress)));
            return Some(button);
        }
        let wanted =
            meaning.can_describe(cx) && !self.changed.read(cx).undescribed(meaning).is_empty();
        wanted.then(|| {
            Button::new("changed-describe", "Describe what’s new")
                .kind(Kind::Primary)
                .icon(Icon::Sparkle)
                .render(palette)
                .debug_selector(|| "changed-describe".to_owned())
                .on_click(cx.listener(|_, _, _, cx| cx.emit(ChangedEvent::Describe)))
        })
    }

    fn line(at: usize, drawn: Drawn, palette: &Palette, cx: &Context<Self>) -> Div {
        let (mark, ink) = drawn.mark;
        div()
            .px(px(S4))
            .py(px(S2))
            .min_h(px(46.))
            .flex()
            .items_center()
            .gap(px(S3))
            .when(at > 0, |d| d.border_t_1().border_color(rgb(palette.line)))
            .child(div().flex_none().w(px(MARK)).child(icon(mark, ICON, ink)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().body().medium().truncate().child(drawn.title))
                    .when(!drawn.beside.is_empty(), |d| {
                        d.child(
                            div()
                                .small()
                                .truncate()
                                .text_color(rgb(palette.muted))
                                .child(drawn.beside),
                        )
                    }),
            )
            .children(drawn.action.map(|(label, event)| {
                Button::new(("changed-act", at), label)
                    .render(palette)
                    .debug_selector(move || format!("changed-act-{at}"))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        // The event stays for the next press.
                        cx.emit(event.clone());
                    }))
            }))
    }

    /// Describe new things by itself, for a saved connection with AI on.
    fn by_itself(&self, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        self.connection?;
        if !ai_switch::on(self.connection, cx) {
            return None;
        }
        let on = self.changed.read(cx).by_itself;
        let row = div()
            .px(px(S4))
            .py(px(S3))
            .flex()
            .items_center()
            .gap(px(S3))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().body().medium().child("Describe new things by itself"))
                    .child(div().small().text_color(rgb(palette.muted)).child(
                        "Once they are seen here. About 2,000 tokens a table. Personal columns stay out",
                    )),
            )
            .child(segmented(
                palette,
                "changed-by-itself",
                [(true, "On", None), (false, "Off", None)],
                on,
                cx,
                |_, on, _, cx| cx.emit(ChangedEvent::ByItself(on)),
            ));
        Some(card(palette).child(row))
    }
}

fn card(palette: &Palette) -> Div {
    div()
        .flex_none()
        .bg(rgb(palette.work))
        .border_1()
        .border_color(rgb(palette.line))
        .rounded(px(RADIUS_LARGE))
}

impl Render for ChangedView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let changed = self.changed.read(cx);
        let lines = changed.said.iter().flat_map(|said| &said.lines);
        let codes = self
            .meaning
            .as_ref()
            .map_or_else(Vec::new, |(meaning, _)| meaning.read(cx).unknown_codes());
        let lines: Vec<Div> = lines
            .map(|line| drawn(line, &changed.empty, self.dialect, palette))
            .chain(
                codes
                    .into_iter()
                    .map(|(table, code)| drawn_code(&table, code, self.dialect, palette)),
            )
            .enumerate()
            .map(|(at, drawn)| Self::line(at, drawn, palette, cx))
            .collect();
        div()
            .id("changed")
            .debug_selector(|| "changed".to_owned())
            .track_focus(&self.focus)
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(S3))
            .p(px(PAGE))
            .bg(rgb(palette.page))
            .text_color(rgb(palette.work_text))
            .child(self.head(palette, cx).pb(px(S1)))
            .when(!lines.is_empty(), |d| {
                d.child(card(palette).overflow_hidden().children(lines))
            })
            .children(self.by_itself(palette, cx))
            .child(div().small().text_color(rgb(palette.muted)).child(
                "Sequelizer also looks when you come back to the window, and after you \
                         run a CREATE, ALTER or DROP.",
            ))
    }
}

fn by_itself_key(connection: i64) -> String {
    sequelizer_store::OwnSetting::DescribeNew.key(connection)
}

impl Shell {
    /// Another connection: what changed on the last one isn't this one's.
    pub(super) fn changes_anew(&mut self, cx: &mut Context<Self>) {
        self.look = Look::default();
        self.changed.update(cx, |changed, cx| {
            *changed = Changed::default();
            cx.notify();
        });
        let Some(id) = self.saved.as_ref().map(|saved| saved.id) else {
            return;
        };
        let asking = cx
            .global::<Local>()
            .ask(move |store| store.setting(&by_itself_key(id)));
        cx.spawn(async move |shell, cx| {
            // Unreadable: it stays off, which sends nothing.
            let on = matches!(asking.await, Some(Ok(Some(_))));
            shell
                .update(cx, |shell, cx| {
                    shell.changed.update(cx, |changed, cx| {
                        changed.by_itself = on;
                        cx.notify();
                    });
                    shell.describe_by_itself(cx);
                })
                .ok();
        })
        .detach();
    }

    /// Reads the list and the catalog again.
    pub(super) fn read_structure(&self, cx: &mut Context<Self>) {
        let Some(connection) = self.link.connection() else {
            return;
        };
        let kept_under = self.link.scope().connection;
        self.explorer.update(cx, |explorer, cx| {
            explorer.load(connection, kept_under, cx);
        });
        Self::load_catalog(connection, kept_under, cx);
    }

    /// The person came back to the window: one row says whether the
    /// structure changed meanwhile, and it is read again only if it did.
    pub(super) fn look_again(&mut self, cx: &Context<Self>) {
        let lately = self.look.at.is_none_or(|at| at.elapsed() < EVERY);
        let Some(connection) = self.quiet().filter(|_| !lately) else {
            return;
        };
        self.look.at = Some(Instant::now());
        let asking = connection.fingerprint();
        cx.spawn(async move |shell, cx| {
            // Not answered: it is looked at the next time.
            let Ok(now) = asking.await else { return };
            shell
                .update(cx, |shell, cx| {
                    let known = shell.look.fingerprint.as_deref();
                    if known.is_some_and(|known| *known != *now) {
                        shell.read_structure(cx);
                    }
                })
                .ok();
        })
        .detach();
    }

    /// A CREATE, ALTER or DROP run here is read once nothing of the
    /// person's is in the way: after its transaction, if it was in one.
    pub(super) fn look_after_change(&mut self, cx: &mut Context<Self>) {
        if self.look.owed && self.quiet().is_some() {
            self.look.owed = false;
            self.read_structure(cx);
        }
    }

    /// The catalog was read and compared: `unseen` is what nobody has
    /// looked at yet.
    pub(super) fn changes_noted(
        &self,
        found: &[Shift],
        unseen: Option<Said>,
        cx: &mut Context<Self>,
    ) {
        self.changed.update(cx, |changed, cx| {
            changed.read_at = jiff::Zoned::now()
                .strftime("Read at %H:%M, from the catalog alone")
                .to_string()
                .into();
            // What was seen stays on the page until something else changes.
            if unseen.is_some() {
                changed.said = unseen;
                changed.seen = false;
            }
            cx.notify();
        });
        if !found.is_empty() {
            self.describe_by_itself(cx);
        }
        // Being looked at already.
        if self
            .tabs
            .get(self.active)
            .and_then(|tab| tab.object.as_ref())
            .is_some_and(ObjectTab::is_changed)
        {
            self.changes_seen(cx);
        }
    }

    /// Describes what is new where the person asked for that once.
    fn describe_by_itself(&self, cx: &mut Context<Self>) {
        if self.changed.read(cx).by_itself {
            self.describe_new(cx);
        }
    }

    fn describe_new(&self, cx: &mut Context<Self>) {
        let Some(hold) = &self.meaning else { return };
        let tables = {
            let meaning = hold.view.read(cx);
            if !meaning.can_describe(cx) {
                return;
            }
            self.changed.read(cx).undescribed(meaning)
        };
        if tables.is_empty() {
            return;
        }
        self.changed.update(cx, |changed, _| {
            changed.described.extend(tables.iter().cloned());
        });
        hold.view
            .update(cx, |meaning, cx| meaning.describe_new(tables, cx));
    }

    /// The person is looking at them: the list's foot is quiet again, and
    /// so is the next window on this database.
    fn changes_seen(&self, cx: &mut Context<Self>) {
        let Link::Open { label, connection } = &self.link else {
            return;
        };
        if self.changed.read(cx).seen || self.changed.read(cx).said.is_none() {
            return;
        }
        self.changed.update(cx, |changed, cx| {
            changed.seen = true;
            cx.notify();
        });
        // The store job's own copies: it runs on the store's thread.
        let (label, database): (Box<str>, Box<str>) =
            (Box::clone(label), connection.database().into());
        cx.global::<Local>().send(move |store| {
            let scope = Scope {
                connection: &label,
                database: &database,
            };
            // Not kept, they are told once more next time.
            store.changes_seen(scope).ok();
        });
        self.read_emptiness(connection, cx);
    }

    /// Asks the statistics how empty each new column is: no row is read,
    /// and nothing but that share is kept.
    fn read_emptiness(&self, connection: &Connection, cx: &Context<Self>) {
        let mut asked: BTreeMap<Name, Vec<Box<str>>> = BTreeMap::new();
        for (table, column) in self.changed.read(cx).said.iter().flat_map(Said::added) {
            if let Some(column) = column {
                // The request owns its names: it goes to the connection.
                asked.entry(table.clone()).or_default().push(column.into());
            }
        }
        if asked.is_empty() {
            return;
        }
        let reading = connection.column_stats(asked.into_iter().collect());
        let changed = self.changed.downgrade();
        cx.spawn(async move |_, cx| {
            // Couldn't be read: the lines say the types alone.
            let Ok(found) = reading.await else { return };
            let empty = found
                .into_iter()
                .flat_map(|(table, stats)| {
                    stats.into_iter().filter_map(move |(column, stat)| {
                        Some(((table.clone(), column), stat.nulls?))
                    })
                })
                .collect();
            changed
                .update(cx, |changed, cx| {
                    changed.empty = empty;
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    /// What changed: its tab, or a new one.
    pub(super) fn open_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = self
            .tabs
            .iter()
            .position(|tab| tab.object.as_ref().is_some_and(ObjectTab::is_changed));
        if let Some(index) = open {
            self.show_tab(index, window, cx);
            self.changes_seen(cx);
            return;
        }
        // The page reads the window's own state.
        let changed = Entity::clone(&self.changed);
        let connection = self.saved.as_ref().map(|saved| saved.id);
        let dialect = self.can().dialect;
        let view = cx.new(|cx| ChangedView::new(changed, (connection, dialect), cx));
        let events = cx.subscribe_in(&view, window, |shell, _, event, window, cx| {
            shell.changed_pressed(event, window, cx);
        });
        self.new_tab("", window, cx);
        let Some(tab) = self.tabs.last_mut() else {
            return;
        };
        tab.object = Some(ObjectTab {
            view: Shown::Changed(view),
            _events: events,
        });
        tab.title = Some("What changed".into());
        if let Some(object) = &tab.object {
            object.focus(window, cx);
        }
        self.place_meaning(cx);
        self.changes_seen(cx);
        cx.notify();
    }

    fn changed_pressed(
        &mut self,
        event: &ChangedEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ChangedEvent::Refresh => self.read_structure(cx),
            ChangedEvent::Open(table) => {
                let (schema, name) = (&table.schema, &table.table);
                self.open_object(schema, name, ObjectKind::Table, true, true, window, cx);
            }
            ChangedEvent::OpenSchema(schema) => {
                self.show_list(true, cx);
                self.explorer
                    .update(cx, |explorer, cx| explorer.show_schema(schema, cx));
                cx.notify();
            }
            ChangedEvent::Say {
                table,
                column,
                value,
            } => {
                let (schema, name) = (&table.schema, &table.table);
                self.open_object(schema, name, ObjectKind::Table, true, true, window, cx);
                let shown = self
                    .tabs
                    .get(self.active)
                    .and_then(|tab| tab.object.as_ref());
                if let Some(Shown::Table(view)) = shown.map(|object| &object.view) {
                    view.update(cx, |view, cx| view.ask_value((column, value), window, cx));
                }
            }
            ChangedEvent::Describe => self.describe_new(cx),
            ChangedEvent::ShowProgress => self.show_page(window, cx),
            ChangedEvent::ByItself(on) => self.describe_new_by_itself(*on, cx),
        }
    }

    fn describe_new_by_itself(&self, on: bool, cx: &mut Context<Self>) {
        let Some(id) = self.saved.as_ref().map(|saved| saved.id) else {
            return;
        };
        self.changed.update(cx, |changed, cx| {
            changed.by_itself = on;
            cx.notify();
        });
        cx.global::<Local>().send(move |store| {
            let key = by_itself_key(id);
            let kept = if on {
                store.set_setting(&key, "yes")
            } else {
                store.forget_setting(&key)
            };
            // Not kept, it holds for as long as the window.
            kept.ok();
        });
        // What is on the page now is new too.
        self.describe_by_itself(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sequelizer_context::Column;

    fn table(schema: &str, name: &str, rows: u64) -> Table {
        let columns = vec![Column::new("id", "bigint"), Column::new("code", "text")];
        Table::new(Name::new(schema, name), columns).with_rows(rows)
    }

    fn shift(name: &str, what: What) -> Shift {
        Shift {
            table: Name::new("sales", name),
            what,
        }
    }

    #[test]
    fn each_change_is_told_in_its_own_words() {
        let now = Catalog::new(vec![
            table("sales", "cards", 412),
            table("sales", "refunds", 9),
        ]);
        let unseen = Unseen {
            since: None,
            shifts: vec![
                shift("cards", What::TableAdded),
                shift("refunds", What::ColumnAdded("code".into())),
                shift(
                    "refunds",
                    What::Retyped("id".into(), "integer".into(), "bigint".into()),
                ),
                shift("products", What::ColumnGone("sku".into())),
                shift("old", What::TableGone),
            ],
        };
        let said = Said::of(unseen, &now, "public");
        let empty = BTreeMap::from([((Name::new("sales", "refunds"), "code".into()), 0.91)]);
        let words: Vec<(String, String, bool)> = said
            .lines
            .iter()
            .map(|line| drawn(line, &empty, Dialect::Postgres, &theme::LIGHT))
            .map(|d| (d.title, d.beside, d.action.is_some()))
            .collect();
        let line = |title: &str, beside: &str, act| (title.to_owned(), beside.to_owned(), act);
        assert_eq!(
            words,
            [
                line("sales.cards, a new table", "2 columns, 412 rows", true),
                line(
                    "sales.refunds.code, a new column",
                    "text, empty in 9 of 10 rows",
                    true
                ),
                line("sales.refunds.id is bigint now", "It was integer", true),
                line("sales.products.sku is gone", "", true),
                // Nothing to open.
                line("sales.old is gone", "", false),
            ]
        );
    }

    #[test]
    fn the_list_counts_changes_until_they_are_seen() {
        let now = Catalog::new(vec![table("sales", "cards", 1)]);
        let unseen = Unseen {
            since: None,
            shifts: vec![shift("cards", What::TableAdded)],
        };
        let mut changed = Changed {
            said: Some(Said::of(unseen, &now, "public")),
            ..Changed::default()
        };
        assert_eq!(changed.unseen_words().as_deref(), Some("1 change"));
        changed.seen = true;
        assert_eq!(changed.unseen_words(), None);
        // The mark in the list stays for as long as the window.
        assert!(changed.is_new("sales", "cards"));
        assert!(!changed.is_new("public", "cards"));
    }

    #[test]
    fn a_columns_emptiness_is_said_in_tenths() {
        assert_eq!(emptiness(0.0), None);
        assert_eq!(emptiness(0.04), None);
        assert_eq!(emptiness(0.12), Some("empty in 1 of 10 rows"));
        assert_eq!(emptiness(0.5), Some("empty in half the rows"));
        assert_eq!(emptiness(0.94), Some("empty in 9 of 10 rows"));
        assert_eq!(emptiness(0.97), Some("empty in nearly every row"));
        assert_eq!(emptiness(1.0), Some("empty in every row"));
        assert_eq!(emptiness(f64::NAN), None);
    }

    #[test]
    fn since_is_said_as_people_say_it() {
        let at = |secs: u64| UNIX_EPOCH + Duration::from_secs(secs);
        let day = 86_400;
        // 1970-01-11, a Sunday, at noon.
        let now = at(day * 10 + 43_200);
        assert_eq!(since_words(at(day * 10 + 33_120), now, 0), "09:12");
        assert_eq!(
            since_words(at(day * 9 + 62_400), now, 0),
            "yesterday, 17:20"
        );
        assert_eq!(since_words(at(day * 7 + 62_400), now, 0), "Thursday, 17:20");
        assert_eq!(since_words(at(62_400), now, 0), "1 Jan, 17:20");
        // This Mac's clock, not UTC: an hour before midnight there is
        // today two hours east.
        assert_eq!(since_words(at(day * 10 - 3_600), now, 7_200), "01:00");
    }
}
