//! The rail's Conversations: what was asked of the assistant on this
//! connection and database, newest first, grouped by day, read from
//! Sequelizer's own file. A click reopens the conversation in the
//! assistant, to read and continue; the trash icon forgets it. A search
//! narrows the list by its first question.

use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    App, Context, Entity, EventEmitter, IntoElement, ListAlignment, ListState, ParentElement,
    Render, SharedString, Styled, Subscription, Task, Window, div, list, prelude::*, px, rgb,
};
use sequelizer_store::{Scope, ThreadSummary};

use crate::assets::Icon;
use crate::field::{FieldEvent, TextField};
use crate::local::Local;
use crate::theme::size::{S1, S3};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::icon_button;
use crate::units;

/// Conversations listed: enough to find one again from the last weeks.
const LIMIT: u32 = 200;
/// One conversation's height: its first question over how long and when.
const ROW: f32 = 48.;
/// A day, in seconds.
const DAY: i64 = 86_400;

/// What the list tells the shell.
pub enum ConversationEvent {
    /// Reopen this conversation in the assistant.
    Open(i64),
    /// This conversation was forgotten.
    Forgot(i64),
}

/// One line of the list: a day's heading, or the conversation at this
/// index.
enum Item {
    Day(SharedString),
    Thread(usize),
}

pub struct ConversationList {
    appearance: Appearance,
    /// The connection's label and database the list is for.
    scope: Option<(Box<str>, Box<str>)>,
    threads: Vec<ThreadSummary>,
    search: Entity<TextField>,
    /// The search's words, lower-cased.
    words: Vec<String>,
    /// The conversation the assistant shows, marked in the list.
    shown: Option<i64>,
    loading: Option<Task<()>>,
    items: Vec<Item>,
    lines: ListState,
    /// This Mac's offset from UTC in seconds, for the day headings.
    offset: i64,
    _search_events: Subscription,
}

impl EventEmitter<ConversationEvent> for ConversationList {}

impl ConversationList {
    pub fn new(appearance: Appearance, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            TextField::new("", cx)
                .with_placeholder("Search conversations")
                .with_appearance(appearance)
        });
        let events = cx.subscribe(&search, |list, field, event: &FieldEvent, cx| match event {
            FieldEvent::Changed => {
                list.words = field
                    .read(cx)
                    .text()
                    .split_whitespace()
                    .map(str::to_lowercase)
                    .collect();
                list.regroup();
                cx.notify();
            }
            // ↵ in the search opens the first match.
            FieldEvent::Submit => {
                if let Some(id) = list.first_listed() {
                    cx.emit(ConversationEvent::Open(id));
                }
            }
        });
        Self {
            appearance,
            scope: None,
            threads: Vec::new(),
            search,
            words: Vec::new(),
            shown: None,
            loading: None,
            items: Vec::new(),
            lines: ListState::new(0, ListAlignment::Top, px(ROW * 4.)),
            offset: 0,
            _search_events: events,
        }
    }

    pub fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        self.search
            .update(cx, |s, cx| s.set_appearance(appearance, cx));
        cx.notify();
    }

    /// Marks the conversation the assistant shows.
    pub fn set_shown(&mut self, shown: Option<i64>, cx: &mut Context<Self>) {
        if self.shown != shown {
            self.shown = shown;
            cx.notify();
        }
    }

    /// Reads the conversations for this connection and database.
    pub fn load(&mut self, connection: &str, database: &str, cx: &Context<Self>) {
        self.scope = Some((connection.into(), database.into()));
        self.reload(cx);
    }

    /// Reads the list again, if it has been read before.
    pub fn reload(&mut self, cx: &Context<Self>) {
        // Copied into the job: the store's thread outlives this call.
        let Some((connection, database)) = self.scope.clone() else {
            return;
        };
        let asked = cx.global::<Local>().ask(move |store| {
            let scope = Scope {
                connection: &connection,
                database: &database,
            };
            // A list that can't be read shows as empty: asking still works.
            (
                store.threads(scope, LIMIT).unwrap_or_default(),
                // Headings in UTC if the clock can't be read.
                store.local_offset().unwrap_or(0),
            )
        });
        self.loading = Some(cx.spawn(async move |this, cx| {
            let Some((threads, offset)) = asked.await else {
                return;
            };
            this.update(cx, |list, cx| {
                list.threads = threads;
                list.offset = offset;
                list.loading = None;
                list.regroup();
                cx.notify();
            })
            // The window closed meanwhile.
            .ok();
        }));
    }

    /// Whether the search keeps conversation `thread`: every word of it
    /// in the first question, in any case.
    fn matches(&self, thread: &ThreadSummary) -> bool {
        let title = thread.title.to_lowercase();
        self.words.iter().all(|word| title.contains(word.as_str()))
    }

    /// Puts a heading before each day's first conversation, newest day
    /// first, keeping those the search matches.
    fn regroup(&mut self) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|d| i64::try_from(d.as_secs()).ok())
            .unwrap_or(0);
        let today = (now + self.offset).div_euclid(DAY);
        let mut items = Vec::with_capacity(self.threads.len() + 8);
        let mut last = None;
        for (index, thread) in self.threads.iter().enumerate() {
            if !self.matches(thread) {
                continue;
            }
            let started = thread
                .started_at
                .duration_since(UNIX_EPOCH)
                .ok()
                .and_then(|d| i64::try_from(d.as_secs()).ok())
                .unwrap_or(0);
            let day = (started + self.offset).div_euclid(DAY);
            if last != Some(day) {
                items.push(Item::Day(units::day_heading(day, today).into()));
                last = Some(day);
            }
            items.push(Item::Thread(index));
        }
        self.items = items;
        self.lines.reset(self.items.len());
    }

    /// The first conversation listed, as the search has it.
    fn first_listed(&self) -> Option<i64> {
        self.items.iter().find_map(|item| match item {
            Item::Thread(index) => self.threads.get(*index).map(|t| t.id),
            Item::Day(_) => None,
        })
    }

    /// Forgets conversation `id`, here and in Sequelizer's file.
    pub fn forget(&mut self, id: i64, cx: &mut Context<Self>) {
        self.threads.retain(|t| t.id != id);
        self.regroup();
        cx.emit(ConversationEvent::Forgot(id));
        let asked = cx.global::<Local>().ask(move |store| {
            // Gone from the list already; a failure leaves it in the file,
            // and it comes back the next time the list is read.
            store.forget_thread(id).ok();
        });
        cx.background_spawn(asked).detach();
        cx.notify();
    }

    /// Line `line` of the list: a day's heading or a conversation.
    fn line(&self, line: usize, view: &Entity<Self>) -> gpui::AnyElement {
        let palette = self.appearance.palette();
        match self.items.get(line) {
            Some(Item::Day(heading)) => div()
                .px(px(S3))
                .pt(px(S3))
                .pb(px(S1))
                .caption()
                .semibold()
                .text_color(rgb(palette.muted))
                .child(heading.clone())
                .into_any_element(),
            Some(Item::Thread(index)) => {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                self.threads.get(*index).map_or_else(
                    || div().into_any_element(),
                    |thread| {
                        let shown = self.shown == Some(thread.id);
                        row(thread, *index, shown, now, palette, view)
                    },
                )
            }
            None => div().into_any_element(),
        }
    }
}

/// How many questions, and when it started: "3 questions · 2 h ago".
fn facts(thread: &ThreadSummary, now: u64) -> String {
    let when = thread
        .started_at
        .duration_since(UNIX_EPOCH)
        .map_or_else(|_| String::new(), |at| units::ago(now, at.as_secs()));
    let questions = units::count(u64::from(thread.turns), "question", "questions");
    format!("{questions} · {when}")
}

/// One conversation: its first question over its facts.
fn row(
    thread: &ThreadSummary,
    index: usize,
    shown: bool,
    now: u64,
    palette: &Palette,
    view: &Entity<ConversationList>,
) -> gpui::AnyElement {
    let id = thread.id;
    // Handles on the view, for the clicks; cheap.
    let (open, forget) = (view.clone(), view.clone());
    let group: SharedString = format!("conversation-{index}").into();
    div()
        .id(index)
        .debug_selector(move || format!("conversation-{index}"))
        .group(group.clone())
        .h(px(ROW))
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .pl(px(S3))
        .pr(px(S1))
        .flex()
        .items_center()
        .gap(px(S1))
        .cursor_pointer()
        .when(shown, |d| d.bg(rgb(palette.chip)))
        .when(!shown, |d| d.hover(|s| s.bg(rgb(palette.hover_side))))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .small()
                        .truncate()
                        .text_color(rgb(palette.tree_text))
                        // Drawn text owns its string.
                        .child(thread.title.to_string()),
                )
                .child(
                    div()
                        .caption()
                        .tabular()
                        .truncate()
                        .text_color(rgb(palette.muted))
                        .child(facts(thread, now)),
                ),
        )
        .child(
            div()
                .flex_none()
                // Shown on the row under the pointer, and the open one.
                .when(!shown, |d| {
                    d.invisible().group_hover(group, Styled::visible)
                })
                .child(
                    icon_button(
                        ("forget-conversation", index),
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
            open.update(cx, |list, cx| {
                list.shown = Some(id);
                cx.emit(ConversationEvent::Open(id));
                cx.notify();
            });
        })
        .into_any_element()
}

impl Render for ConversationList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        let searching = !self.words.is_empty();
        let base =
            div()
                .size_full()
                .flex()
                .flex_col()
                .text_color(rgb(palette.tree_text))
                .body()
                .child(
                    div()
                        .flex_none()
                        .px(px(S3))
                        .pt(px(S3))
                        .pb(px(crate::theme::size::S2))
                        .flex()
                        .justify_between()
                        .caption()
                        .child(
                            div()
                                .semibold()
                                .text_color(rgb(palette.muted))
                                .child("CONVERSATIONS"),
                        )
                        .when(!self.threads.is_empty(), |d| {
                            d.child(div().tabular().text_color(rgb(palette.muted)).child(
                                units::count(
                                    u64::try_from(self.threads.len()).unwrap_or(u64::MAX),
                                    "conversation",
                                    "conversations",
                                ),
                            ))
                        }),
                )
                .child(
                    div()
                        .flex_none()
                        .px(px(S3))
                        .pb(px(crate::theme::size::S2))
                        // An entity handle is a cheap reference.
                        .child(self.search.clone()),
                );
        if self.items.is_empty() {
            let (title, detail) = match (&self.scope, &self.loading) {
                (None, _) => (
                    "No connection",
                    "Conversations are kept per connection and database.",
                ),
                (Some(_), Some(_)) => ("Reading…", ""),
                (Some(_), None) if searching => (
                    "Nothing matches",
                    "Search looks for every word in a conversation's first question.",
                ),
                (Some(_), None) => (
                    "No conversations yet",
                    "What you ask the assistant (⌘I) is kept here, on this Mac only: the questions and answers, never the rows it saw.",
                ),
            };
            return base.child(
                div()
                    .px(px(S3))
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(div().semibold().child(title))
                    .child(div().small().text_color(rgb(palette.muted)).child(detail)),
            );
        }
        let view = cx.entity();
        base.child(
            list(self.lines.clone(), move |line, _, cx| {
                view.read(cx).line(line, &view)
            })
            .flex_1(),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use gpui::{TestAppContext, VisualTestContext};
    use sequelizer_store::Scope;

    use super::{ConversationList, Item};
    use crate::local::Local;
    use crate::theme::Appearance;

    fn settle(cx: &mut VisualTestContext, done: impl Fn(&mut VisualTestContext) -> bool) {
        let started = std::time::Instant::now();
        while !done(cx) {
            assert!(started.elapsed().as_secs() < 10, "the store never answered");
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    fn titles(list: &gpui::Entity<ConversationList>, cx: &VisualTestContext) -> Vec<String> {
        list.read_with(cx, |l, _| {
            l.items
                .iter()
                .filter_map(|item| match item {
                    Item::Thread(i) => l.threads.get(*i).map(|t| t.title.to_string()),
                    Item::Day(_) => None,
                })
                .collect()
        })
    }

    #[gpui::test]
    fn conversations_are_listed_searched_and_forgotten(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| cx.set_global(Local::start(None).unwrap()));
        let started = cx.update(|cx| {
            cx.global::<Local>().ask(|store| {
                let scope = Scope {
                    connection: "dev",
                    database: "shop",
                };
                for title in ["Which orders are late?", "Who can read customers?"] {
                    store.start_thread(scope, title, SystemTime::now()).unwrap();
                }
                // Another database's conversation isn't listed here.
                let elsewhere = Scope {
                    connection: "dev",
                    database: "other",
                };
                store
                    .start_thread(elsewhere, "Not this one", SystemTime::now())
                    .unwrap();
            })
        });
        cx.foreground_executor().block_on(started);
        let (list, cx) =
            cx.add_window_view(|_, cx| ConversationList::new(Appearance::default(), cx));
        list.update(cx, |list, cx| list.load("dev", "shop", cx));
        settle(cx, |cx| list.read_with(cx, |l, _| !l.threads.is_empty()));

        // Newest first, under today's heading.
        list.read_with(cx, |l, _| {
            assert!(matches!(&l.items[0], Item::Day(day) if day.as_ref() == "Today"));
        });
        assert_eq!(
            titles(&list, cx),
            ["Who can read customers?", "Which orders are late?"]
        );

        // The search keeps those with every word, in any case.
        let search = list.read_with(cx, |l, _| l.search.clone());
        search.update(cx, |field, cx| field.set_text("ORDERS late", cx));
        cx.run_until_parked();
        assert_eq!(titles(&list, cx), ["Which orders are late?"]);
        search.update(cx, |field, cx| field.set_text("", cx));
        cx.run_until_parked();

        // Forgotten, it is gone here and from the file.
        let id = list.read_with(cx, |l, _| l.threads[0].id);
        list.update(cx, |list, cx| list.forget(id, cx));
        assert_eq!(titles(&list, cx), ["Which orders are late?"]);
        list.update(cx, |list, cx| list.reload(cx));
        settle(cx, |cx| list.read_with(cx, |l, _| l.loading.is_none()));
        assert_eq!(titles(&list, cx), ["Which orders are late?"]);
    }
}
