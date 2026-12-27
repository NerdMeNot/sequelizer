//! The rail's History: what ran on this connection and database, newest
//! first, read from Sequelizer's own file, with a search. A click shows
//! the whole statement in a card over the editor ([`HistoryPreview`]),
//! from which it is added to the end of the query tab, leaving what is
//! there as it was, or opened in a tab of its own. The list is grouped
//! by day on this Mac's clock; ↑ and ↓ in the card move through it.

use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    App, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    KeyBinding, ListAlignment, ListState, ParentElement, PromptLevel, Render, SharedString, Styled,
    Subscription, Task, Window, actions, div, list, prelude::*, px, rgb,
};
use sequelizer_store::{Actor, HistoryEntry, Scope};

use super::flat::{list_empty, list_heading, list_search};
use crate::assets::Icon;
use crate::editor::{Source, SqlEditor};
use crate::field::{FieldEvent, TextField};
use crate::local::Local;
use crate::theme::size::{RADIUS, RADIUS_LARGE, S1, S2, S3, S4};
use crate::theme::ty::{LH_CODE, Type as _};
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, icon_button, popover_shadow, tip};
use crate::units;

/// Entries listed: history is for finding a recent statement again; older
/// ones are a search away.
const LIMIT: u32 = 200;
/// One entry's height: its first line over when, how long and how it ended.
const ROW: f32 = 48.;
/// The card's width, and the most lines of code it shows before scrolling.
const CARD: f32 = 560.;
const CARD_LINES: usize = 14;

/// A day's heading above its statements.
const DAY: i64 = 86_400;

actions!(history_preview, [Close, Add, OpenNew, Previous, Next]);

const CONTEXT: &str = "HistoryPreview";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Close, Some(CONTEXT)),
        KeyBinding::new("enter", Add, Some(CONTEXT)),
        KeyBinding::new("cmd-enter", OpenNew, Some(CONTEXT)),
        KeyBinding::new("up", Previous, Some(CONTEXT)),
        KeyBinding::new("down", Next, Some(CONTEXT)),
    ]);
}

/// What the list tells the shell.
pub enum HistoryEvent {
    /// An entry was clicked: show it.
    Picked,
    /// The list was read (or couldn't be).
    Listed,
    /// The entry in the card was deleted: close it.
    Forgot,
}

/// One line of the list: a day's heading, or the entry at this index.
enum Item {
    Day(SharedString),
    Entry(usize),
}

pub struct HistoryList {
    /// The connection's label and database the list is for.
    scope: Option<(Box<str>, Box<str>)>,
    entries: Vec<HistoryEntry>,
    /// Every statement history holds for this scope, not only those listed.
    total: Option<u64>,
    search: Entity<TextField>,
    /// The entry shown in the card, by id: it stays picked as the list is
    /// read again.
    picked: Option<i64>,
    loading: Option<Task<()>>,
    /// How many times the list has been read.
    reads: u32,
    /// The list's lines, headings among the entries, and where it is
    /// scrolled to.
    items: Vec<Item>,
    lines: ListState,
    /// This Mac's offset from UTC in seconds, for the day headings.
    offset: i64,
    _search_events: Subscription,
}

impl EventEmitter<HistoryEvent> for HistoryList {}

impl HistoryList {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            TextField::new("", cx)
                .with_icon(Icon::Search)
                .with_placeholder("Search history")
        });
        let events = cx.subscribe(&search, |list, _, event: &FieldEvent, cx| match event {
            FieldEvent::Changed => list.reload(cx),
            // ↵ in the search shows the first match.
            FieldEvent::Submit => list.pick(0, cx),
        });
        Self {
            scope: None,
            entries: Vec::new(),
            total: None,
            search,
            picked: None,
            loading: None,
            reads: 0,
            items: Vec::new(),
            lines: ListState::new(0, ListAlignment::Top, px(ROW * 4.)),
            offset: 0,
            _search_events: events,
        }
    }

    /// Reads history for this connection and database.
    pub fn load(&mut self, connection: &str, database: &str, cx: &Context<Self>) {
        let scope = (connection.into(), database.into());
        if self.scope.as_ref() != Some(&scope) {
            self.picked = None;
        }
        self.scope = Some(scope);
        self.reload(cx);
    }

    /// Reads the list again, as the search has it.
    pub fn reload(&mut self, cx: &Context<Self>) {
        // Copied into the job: the store's thread outlives this call.
        let Some((connection, database)) = self.scope.clone() else {
            return;
        };
        let search: Box<str> = self.search.read(cx).text().trim().into();
        let asked = cx.global::<Local>().ask(move |store| {
            let scope = Scope {
                connection: &connection,
                database: &database,
            };
            let search = Some(&*search).filter(|s| !s.is_empty());
            // A history that can't be read shows as empty, not as an error:
            // it is a convenience, and running statements doesn't need it.
            (
                store.history(scope, search, LIMIT).unwrap_or_default(),
                store.history_count(scope).ok(),
                // Headings in UTC if the clock can't be read.
                store.local_offset().unwrap_or(0),
            )
        });
        self.loading = Some(cx.spawn(async move |this, cx| {
            let Some((entries, total, offset)) = asked.await else {
                return;
            };
            this.update(cx, |list, cx| {
                list.entries = entries;
                list.total = total;
                list.offset = offset;
                list.regroup();
                list.loading = None;
                list.reads = list.reads.saturating_add(1);
                cx.emit(HistoryEvent::Listed);
                cx.notify();
            })
            // The window closed meanwhile.
            .ok();
        }));
    }

    /// How many times the list has been read.
    pub const fn reads(&self) -> u32 {
        self.reads
    }

    /// The entry the card shows, if it is still listed.
    pub fn picked(&self) -> Option<&HistoryEntry> {
        let id = self.picked?;
        self.entries.iter().find(|e| e.id == id)
    }

    /// Puts a heading before each day's first entry, newest day first.
    fn regroup(&mut self) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|d| i64::try_from(d.as_secs()).ok())
            .unwrap_or(0);
        let today = (now + self.offset).div_euclid(DAY);
        let mut items = Vec::with_capacity(self.entries.len() + 8);
        let mut last = None;
        for (index, entry) in self.entries.iter().enumerate() {
            let day = (entry.ran_at + self.offset).div_euclid(DAY);
            if last != Some(day) {
                items.push(Item::Day(units::day_heading(day, today).into()));
                last = Some(day);
            }
            items.push(Item::Entry(index));
        }
        self.items = items;
        self.lines.reset(self.items.len());
    }

    /// Shows entry `index` (from 0) in the card.
    pub fn pick(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.select(index, cx) {
            cx.emit(HistoryEvent::Picked);
        }
    }

    /// Shows the entry after (or before) the one in the card.
    pub fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let at = self
            .picked
            .and_then(|id| self.entries.iter().position(|e| e.id == id));
        let next = match (at, forward) {
            (None, _) => 0,
            (Some(at), true) => at
                .saturating_add(1)
                .min(self.entries.len().saturating_sub(1)),
            (Some(at), false) => at.saturating_sub(1),
        };
        if Some(next) != at {
            self.pick(next, cx);
        }
    }

    /// Marks entry `index` picked without telling the shell; whether
    /// there is one.
    pub fn select(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        let Some(entry) = self.entries.get(index) else {
            return false;
        };
        self.picked = Some(entry.id);
        let line = self
            .items
            .iter()
            .position(|item| matches!(item, Item::Entry(i) if *i == index));
        if let Some(line) = line {
            self.lines.scroll_to_reveal_item(line);
        }
        cx.notify();
        true
    }

    /// Deletes entry `id` from history, here and in Sequelizer's file.
    pub fn forget(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some((connection, database)) = self.scope.clone() else {
            return;
        };
        self.entries.retain(|e| e.id != id);
        self.total = self.total.map(|t| t.saturating_sub(1));
        self.regroup();
        if self.picked.take_if(|picked| *picked == id).is_some() {
            cx.emit(HistoryEvent::Forgot);
        }
        let asked = cx.global::<Local>().ask(move |store| {
            let scope = Scope {
                connection: &connection,
                database: &database,
            };
            // Gone from the list already; a failure leaves it in the file,
            // and it comes back the next time the list is read.
            let done = store.forget_history(scope, id);
            store.noted(done);
        });
        cx.background_spawn(asked).detach();
        cx.notify();
    }

    /// Asks, then deletes everything history holds for this connection and
    /// database, listed or not.
    fn ask_to_clear(&self, window: &mut Window, cx: &mut Context<Self>) {
        // Copied for the job: it is what the person was asked about, even
        // if the window has moved to another database meanwhile.
        let Some((connection, database)) = self.scope.clone() else {
            return;
        };
        let many = self.total.map_or_else(
            || "Every statement".to_owned(),
            |total| units::count(total, "statement", "statements"),
        );
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Clear the history of {database} on {connection}?"),
            Some(&format!(
                "{many} will be deleted from this Mac for good. Saved SQL, questions and the record of what the assistant ran stay."
            )),
            &["Clear", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |list, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let asked = cx.update(|_, cx| {
                cx.global::<Local>().ask(move |store| {
                    store.clear_history(Scope {
                        connection: &connection,
                        database: &database,
                    })
                })
            });
            // The window closed meanwhile.
            let Ok(asked) = asked else { return };
            let cleared = matches!(asked.await, Some(Ok(())));
            list.update_in(cx, |list, window, cx| {
                if cleared {
                    list.picked = None;
                    cx.emit(HistoryEvent::Forgot);
                } else {
                    // Its one button only closes it.
                    drop(window.prompt(
                        PromptLevel::Critical,
                        "The history couldn\u{2019}t be cleared",
                        Some("Sequelizer\u{2019}s file can\u{2019}t be written just now. What is still there is in the list."),
                        &["OK"],
                        cx,
                    ));
                }
                list.reload(cx);
            })
            // The window closed meanwhile.
            .ok();
        })
        .detach();
    }

    /// Under the list: how much is kept, and Clear.
    fn foot(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement + use<> {
        let kept = self
            .total
            .map(|total| units::count(total, "statement", "statements"));
        div()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .pl(px(S4))
            .pr(px(S2))
            .py(px(S1))
            .border_t_1()
            .border_color(rgb(palette.border))
            .child(
                div()
                    .caption()
                    .tabular()
                    .text_color(rgb(palette.muted))
                    .children(kept),
            )
            .child(
                Button::new("clear-history", "Clear\u{2026}")
                    .kind(Kind::Quiet)
                    .small()
                    .render(palette)
                    .debug_selector(|| "clear-history".to_owned())
                    .on_click(cx.listener(|list, _, window, cx| list.ask_to_clear(window, cx))),
            )
    }

    /// The card closed: nothing is picked.
    pub fn unpick(&mut self, cx: &mut Context<Self>) {
        self.picked = None;
        cx.notify();
    }

    /// Line `line` of the list: a day's heading or an entry.
    fn line(&self, line: usize, view: &Entity<Self>, palette: &Palette) -> gpui::AnyElement {
        match self.items.get(line) {
            // A shared string: a cheap reference.
            Some(Item::Day(heading)) => list_heading(heading.clone(), palette).into_any_element(),
            Some(Item::Entry(index)) => self.entries.get(*index).map_or_else(
                || div().into_any_element(),
                |entry| {
                    let picked = self.picked == Some(entry.id);
                    row(entry, *index, picked, self.offset, palette, view)
                },
            ),
            None => div().into_any_element(),
        }
    }
}

/// When, how long, and how it ended, in words: "3 min ago · 4 ms · 100 rows".
fn facts(entry: &HistoryEntry, now: u64) -> (String, bool) {
    let when = u64::try_from(entry.ran_at).map_or_else(|_| String::new(), |at| units::ago(now, at));
    let took = units::duration(std::time::Duration::from_millis(u64::from(
        entry.duration_ms,
    )));
    let (ended, failed) = match (&entry.error, entry.rows) {
        (Some(_), _) => ("failed".to_owned(), true),
        (None, Some(rows)) => (units::count(rows, "row", "rows"), false),
        (None, None) => ("done".to_owned(), false),
    };
    let by = match entry.actor {
        Actor::Person => "",
        Actor::Ai => " · by the assistant",
    };
    (format!("{when} · {took} · {ended}{by}"), failed)
}

/// The same in a row of the list, under its day: "14:02 · 112 ms", or
/// "11:15 · 3 rows" for a change, or "17:18 · failed". `offset` is this
/// Mac's from UTC.
fn brief(entry: &HistoryEntry, offset: i64) -> (String, bool) {
    let minutes = (entry.ran_at + offset).rem_euclid(DAY) / 60;
    let reads = first_code_line(&entry.sql)
        .split_whitespace()
        .next()
        .is_some_and(|word| {
            ["select", "with", "table", "values", "show", "explain"]
                .iter()
                .any(|read| word.eq_ignore_ascii_case(read))
        });
    let (ended, failed) = match (&entry.error, entry.rows) {
        (Some(_), _) => ("failed".to_owned(), true),
        (None, Some(rows)) if !reads => (units::count(rows, "row", "rows"), false),
        (None, _) => {
            let took = std::time::Duration::from_millis(u64::from(entry.duration_ms));
            (units::duration(took), false)
        }
    };
    let by = match entry.actor {
        Actor::Person => "",
        Actor::Ai => " · by the assistant",
    };
    let (hour, minute) = (minutes / 60, minutes % 60);
    (format!("{hour:02}:{minute:02} · {ended}{by}"), failed)
}

/// The first line that is code, not a comment, for a row; a statement
/// that is all comment shows its first line.
pub fn first_code_line(sql: &str) -> String {
    let lines = || sql.lines().map(str::trim).filter(|l| !l.is_empty());
    let code = lines().find(|l| !l.starts_with("--"));
    let line = code.or_else(|| lines().next()).unwrap_or("");
    if lines().nth(1).is_some() {
        format!("{line} …")
    } else {
        line.to_owned()
    }
}

/// One statement: its first line of code over its facts.
fn row(
    entry: &HistoryEntry,
    index: usize,
    picked: bool,
    offset: i64,
    palette: &Palette,
    view: &Entity<HistoryList>,
) -> gpui::AnyElement {
    let (facts, failed) = brief(entry, offset);
    let id = entry.id;
    // Handles on the view, for the clicks; cheap.
    let (open, forget) = (view.clone(), view.clone());
    let group: SharedString = format!("history-{index}").into();
    div()
        .id(index)
        .debug_selector(move || format!("history-{index}"))
        .group(group.clone())
        .h(px(ROW))
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .pl(px(S2))
        .pr(px(S1))
        .rounded(px(RADIUS))
        .flex()
        .items_center()
        .gap(px(S1))
        .cursor_pointer()
        .when(picked, |d| d.bg(rgb(palette.selection)))
        .when(!picked, |d| d.hover(|s| s.bg(rgb(palette.hover_side))))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .small()
                        .mono()
                        .truncate()
                        .text_color(rgb(palette.tree_text))
                        .child(first_code_line(&entry.sql)),
                )
                .child(
                    div()
                        .caption()
                        .tabular()
                        .truncate()
                        .text_color(rgb(if failed {
                            palette.danger
                        } else {
                            palette.muted
                        }))
                        .child(facts),
                ),
        )
        .child(
            div()
                .debug_selector(move || format!("forget-history-{index}"))
                .flex_none()
                // Shown on the row under the pointer, and the picked one.
                .when(!picked, |d| {
                    d.invisible().group_hover(group, Styled::visible)
                })
                .child(
                    icon_button(
                        ("forget-history", index),
                        Icon::Trash,
                        palette.muted,
                        palette,
                    )
                    .on_click(move |_, _, cx: &mut App| {
                        cx.stop_propagation();
                        forget.update(cx, |list, cx| list.forget(id, cx));
                    }),
                ),
        )
        .on_click(move |_, _, cx: &mut App| {
            open.update(cx, |list, cx| list.pick(index, cx));
        })
        .into_any_element()
}

impl Render for HistoryList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let searching = !self.search.read(cx).text().trim().is_empty();
        let base = div()
            .size_full()
            .flex()
            .flex_col()
            .text_color(rgb(palette.tree_text))
            .body()
            .child(list_search(&self.search));
        if self.entries.is_empty() {
            let (title, detail) = match (&self.scope, &self.loading) {
                (None, _) => (
                    "No connection",
                    "History is kept per connection and database.",
                ),
                (Some(_), Some(_)) => ("Reading…", ""),
                (Some(_), None) if searching => (
                    "Nothing matches",
                    "Search looks for every word, at the start of words in the SQL.",
                ),
                (Some(_), None) => (
                    "Nothing has run yet",
                    "The last 10,000 statements you run are kept here, on this Mac only.",
                ),
            };
            return base.child(list_empty(title, detail, palette));
        }
        let view = cx.entity();
        base.child(
            list(self.lines.clone(), move |line, _, cx| {
                view.read(cx).line(line, &view, theme::palette(cx))
            })
            .flex_1()
            .mx(px(S2)),
        )
        .child(self.foot(palette, cx))
    }
}

/// What the card tells the shell.
pub enum PreviewEvent {
    /// Add this statement to the end of the active query tab.
    Add(Box<str>),
    /// Open it in a tab of its own.
    Open(Box<str>),
    /// Show the entry after (true) or before it.
    Step(bool),
    Closed,
}

/// The whole of one statement from history, read-only, over the editor:
/// what it was, when, how long, how it ended, and where it can go.
pub struct HistoryPreview {
    focus: FocusHandle,
    entry: Option<HistoryEntry>,
    code: Entity<SqlEditor>,
    /// The tab Add puts it in ("Query 3"), or none: Add opens a new one.
    target: Option<SharedString>,
}

impl EventEmitter<PreviewEvent> for HistoryPreview {}

impl Focusable for HistoryPreview {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

impl HistoryPreview {
    pub fn new(source: Source, cx: &mut Context<Self>) -> Self {
        let code = cx.new(|cx| {
            let mut editor = SqlEditor::read_only("", cx);
            editor.set_source(source, cx);
            editor
        });
        Self {
            focus: cx.focus_handle(),
            entry: None,
            code,
            target: None,
        }
    }

    /// Shows `entry`, whose Add goes to `target` (a new tab when none).
    pub fn show(
        &mut self,
        entry: HistoryEntry,
        target: Option<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.code.update(cx, |c, cx| {
            c.replace_all(&entry.sql, cx);
            // From its first line, not where the cursor was left.
            c.go_to_line(0, cx);
        });
        self.entry = Some(entry);
        self.target = target;
        cx.notify();
    }

    pub fn is_shown(&self) -> bool {
        self.entry.is_some()
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.entry.take().is_some() {
            cx.emit(PreviewEvent::Closed);
            cx.notify();
        }
    }

    pub fn add(&mut self, cx: &mut Context<Self>) {
        if let Some(entry) = self.entry.take() {
            cx.emit(PreviewEvent::Add(entry.sql));
            cx.notify();
        }
    }

    pub fn open(&mut self, cx: &mut Context<Self>) {
        if let Some(entry) = self.entry.take() {
            cx.emit(PreviewEvent::Open(entry.sql));
            cx.notify();
        }
    }

    /// The card's buttons: Add to the tab (or a new one), Open in a new
    /// tab, Copy.
    fn actions(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let add: SharedString = self.target.as_ref().map_or_else(
            || "Add to a new tab".into(),
            |name| format!("Add to {name}").into(),
        );
        div()
            .flex()
            .items_center()
            .gap(px(S2))
            .child(
                Button::new("history-add", add)
                    .kind(Kind::Secondary)
                    .keys("↵")
                    .render(palette)
                    .on_click(cx.listener(|card, _, _, cx| card.add(cx))),
            )
            .when(self.target.is_some(), |d| {
                d.child(
                    Button::new("history-open", "Open in new tab")
                        .kind(Kind::Quiet)
                        .keys("⌘↵")
                        .render(palette)
                        .on_click(cx.listener(|card, _, _, cx| card.open(cx))),
                )
            })
            .child(div().flex_1())
            .child(
                Button::new("history-copy", "Copy")
                    .kind(Kind::Quiet)
                    .render(palette)
                    .on_click(cx.listener(|card, _, _, cx| {
                        if let Some(entry) = &card.entry {
                            cx.write_to_clipboard(ClipboardItem::new_string(entry.sql.to_string()));
                        }
                    })),
            )
    }
}

impl Render for HistoryPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let Some(entry) = &self.entry else {
            return div().id("history-preview");
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let (facts, failed) = facts(entry, now);
        // Every line the editor draws, a last empty one included.
        let lines = (entry.sql.matches('\n').count() + 1).clamp(1, CARD_LINES);
        // A count of at most CARD_LINES: exact in f32.
        let code_height = f32::from(u16::try_from(lines).unwrap_or(1)) * LH_CODE + 2. * S3;
        div()
            .id("history-preview")
            .debug_selector(|| "history-preview".to_owned())
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|card, _: &Close, _, cx| card.close(cx)))
            .on_action(cx.listener(|card, _: &Add, _, cx| card.add(cx)))
            .on_action(cx.listener(|card, _: &OpenNew, _, cx| card.open(cx)))
            .on_action(cx.listener(|_, _: &Previous, _, cx| cx.emit(PreviewEvent::Step(false))))
            .on_action(cx.listener(|_, _: &Next, _, cx| cx.emit(PreviewEvent::Step(true))))
            .occlude()
            .w(px(CARD))
            .max_w_full()
            .p(px(S4))
            .flex()
            .flex_col()
            .gap(px(S3))
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.work))
            .shadow(popover_shadow(palette))
            .text_color(rgb(palette.work_text))
            .body()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .small()
                            .tabular()
                            .truncate()
                            .text_color(rgb(if failed {
                                palette.danger
                            } else {
                                palette.muted
                            }))
                            .child(facts),
                    )
                    .child(
                        icon_button("history-close", Icon::Close, palette.muted, palette)
                            .tooltip(tip("Close", Some("esc")))
                            .on_click(cx.listener(|card, _, _, cx| card.close(cx))),
                    ),
            )
            .child(
                div()
                    .h(px(code_height))
                    .py(px(S2))
                    .rounded(px(RADIUS))
                    .border_1()
                    .border_color(rgb(palette.line))
                    // An entity handle is a cheap reference.
                    .child(self.code.clone()),
            )
            .children(entry.error.as_ref().map(|error| {
                div()
                    .small()
                    .text_color(rgb(palette.danger))
                    .child(error.to_string())
            }))
            .child(self.actions(palette, cx))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};
    use sequelizer_store::{Actor, HistoryEntry, Ran, Scope};

    use super::{HistoryList, Item, brief, first_code_line};
    use crate::local::Local;

    use crate::units::ago;

    /// Runs until `done`, letting the store's thread answer.
    fn settle(cx: &mut VisualTestContext, done: impl Fn(&mut VisualTestContext) -> bool) {
        let started = std::time::Instant::now();
        while !done(cx) {
            assert!(started.elapsed().as_secs() < 10, "the store never answered");
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    fn picked(list: &gpui::Entity<HistoryList>, cx: &VisualTestContext) -> Option<String> {
        list.read_with(cx, |l, _| l.picked().map(|e| e.sql.to_string()))
    }

    #[gpui::test]
    fn the_list_is_headed_by_day_and_stepped_through(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| cx.set_global(Local::start(None).unwrap()));
        let recorded = cx.update(|cx| {
            cx.global::<Local>().ask(|store| {
                for sql in ["SELECT 1", "SELECT 2", "SELECT 3"] {
                    store
                        .record(&Ran {
                            scope: Scope {
                                connection: "dev",
                                database: "shop",
                            },
                            sql,
                            actor: Actor::Person,
                            duration_ms: 1,
                            rows: Some(1),
                            error: None,
                        })
                        .unwrap();
                }
            })
        });
        cx.foreground_executor().block_on(recorded);
        let (list, cx) = cx.add_window_view(|_, cx| HistoryList::new(cx));
        list.update(cx, |list, cx| list.load("dev", "shop", cx));
        settle(cx, |cx| list.read_with(cx, |l, _| l.reads() == 1));

        // Everything ran today: one heading, then the three, newest first.
        list.read_with(cx, |list, _| {
            assert!(matches!(&list.items[0], Item::Day(day) if day.as_ref() == "Today"));
            assert_eq!(list.items.len(), 4);
        });
        list.update(cx, |list, cx| list.step(true, cx));
        assert_eq!(picked(&list, cx).as_deref(), Some("SELECT 3"));
        list.update(cx, |list, cx| list.step(true, cx));
        list.update(cx, |list, cx| list.step(true, cx));
        list.update(cx, |list, cx| list.step(true, cx));
        // The last stays the last.
        assert_eq!(picked(&list, cx).as_deref(), Some("SELECT 1"));
        list.update(cx, |list, cx| list.step(false, cx));
        assert_eq!(picked(&list, cx).as_deref(), Some("SELECT 2"));

        // Deleting the picked one unpicks it, here and in the file.
        let id = list.read_with(cx, |l, _| l.picked().map(|e| e.id)).unwrap();
        list.update(cx, |list, cx| list.forget(id, cx));
        assert_eq!(picked(&list, cx), None);
        list.update(cx, |list, cx| list.reload(cx));
        settle(cx, |cx| list.read_with(cx, |l, _| l.reads() == 2));
        let left: Vec<String> = list.read_with(cx, |l, _| {
            l.entries.iter().map(|e| e.sql.to_string()).collect()
        });
        assert_eq!(left, ["SELECT 3", "SELECT 1"]);
        assert_eq!(list.read_with(cx, |l, _| l.total), Some(2));

        // Clear asks first, and takes all of it.
        list.update_in(cx, |list, window, cx| list.ask_to_clear(window, cx));
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert_eq!(list.read_with(cx, |l, _| l.entries.len()), 2);
        list.update(cx, |list, cx| list.step(true, cx));
        list.update_in(cx, |list, window, cx| list.ask_to_clear(window, cx));
        cx.simulate_prompt_answer("Clear");
        settle(cx, |cx| list.read_with(cx, |l, _| l.reads() == 3));
        assert_eq!(picked(&list, cx), None);
        assert_eq!(
            list.read_with(cx, |l, _| (l.entries.len(), l.total)),
            (0, Some(0))
        );
    }

    #[test]
    fn times_read_as_people_say_them() {
        let now = 1_000_000;
        assert_eq!(ago(now, now - 5), "just now");
        assert_eq!(ago(now, now - 4 * 60), "4 min ago");
        assert_eq!(ago(now, now - 2 * 3_600), "2 h ago");
        assert_eq!(ago(now, now - 30 * 3_600), "yesterday");
        assert_eq!(ago(now, now - 3 * 86_400), "3 days ago");
        // A clock that moved back reads as now, not as the future.
        assert_eq!(ago(now, now + 50), "just now");
    }

    #[test]
    fn a_row_says_when_and_what_matters_about_it() {
        let ran = |sql: &str, rows, error: Option<&str>| HistoryEntry {
            id: 1,
            sql: sql.into(),
            actor: Actor::Person,
            ran_at: 14 * 3_600 + 2 * 60,
            duration_ms: 112,
            rows,
            error: error.map(Into::into),
        };
        let said = |entry, offset| brief(&entry, offset).0;
        assert_eq!(said(ran("SELECT 1", Some(9), None), 0), "14:02 · 112 ms");
        let update = "-- tidy\nUPDATE t SET a = 1";
        assert_eq!(said(ran(update, Some(3), None), 3_600), "15:02 · 3 rows");
        // East of Greenwich, past midnight.
        assert_eq!(
            said(ran("nope", None, Some("no")), 36_000),
            "00:02 · failed"
        );
    }

    #[test]
    fn a_row_shows_code_before_comments() {
        assert_eq!(
            first_code_line("-- A scratch editor.\n\nSELECT 1;"),
            "SELECT 1; …"
        );
        assert_eq!(first_code_line("SELECT 1"), "SELECT 1");
        assert_eq!(first_code_line("-- only words"), "-- only words");
        assert_eq!(first_code_line(""), "");
    }
}
