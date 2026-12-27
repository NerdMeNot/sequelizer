//! Converse's conversations: what was asked on this connection and
//! database, the pinned ones first, then by day, read from Sequelizer's
//! own file. A click opens one, to read and continue; its menu renames
//! it, pins it, writes it to a Markdown file or deletes it. A search
//! narrows the list by what was said in each: its name, a question, an
//! answer or a query.

use std::fmt::Write as _;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    App, Context, Div, Entity, EventEmitter, Focusable as _, IntoElement, ListAlignment, ListState,
    MouseButton, MouseDownEvent, ParentElement, Pixels, Point, Render, SharedString, Styled,
    Subscription, Task, Window, anchored, deferred, div, list, prelude::*, px, rgb,
};
use sequelizer_store::{Scope, ThreadSummary, ThreadTurn};

use super::export_rows::write_whole;
use crate::assets::Icon;
use crate::field::{FieldEvent, TextField};
use crate::local::Local;
use crate::theme::size::{HAIR, RADIUS, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{icon_button, menu_panel, menu_row, menu_rule, tip};
use crate::units;

/// Conversations listed: enough to find one again from the last weeks.
const LIMIT: u32 = 200;
/// One conversation's height: its name, and the room to the next.
const ROW: f32 = 32.;
/// A day, in seconds.
const DAY: i64 = 86_400;

/// What the list tells the shell.
pub enum ConversationEvent {
    /// Show this conversation.
    Open(i64),
    /// Start a new one.
    New,
    /// They were read (again).
    Read,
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
    /// The connection's label and database the list is for.
    scope: Option<(Box<str>, Box<str>)>,
    threads: Vec<ThreadSummary>,
    search: Entity<TextField>,
    /// The search's words, lower-cased.
    words: Vec<String>,
    /// The conversations that say them, once looked through.
    saying: Vec<i64>,
    looking: Option<Task<()>>,
    /// The conversation the assistant shows, marked in the list.
    shown: Option<i64>,
    loading: Option<Task<()>>,
    items: Vec<Item>,
    lines: ListState,
    /// This Mac's offset from UTC in seconds, for the day headings.
    offset: i64,
    /// The conversation whose menu is open, and where.
    menu: Option<(i64, Point<Pixels>)>,
    /// The conversation being renamed, in place.
    naming: Option<(i64, Entity<TextField>, Subscription)>,
    /// What became of writing one to a file, when it went wrong.
    trouble: Option<SharedString>,
    _search_events: Subscription,
}

impl EventEmitter<ConversationEvent> for ConversationList {}

impl ConversationList {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            TextField::new("", cx)
                .with_icon(Icon::Search)
                .with_placeholder("Search conversations")
        });
        let events = cx.subscribe(&search, |list, field, event: &FieldEvent, cx| match event {
            FieldEvent::Changed => {
                list.words = field
                    .read(cx)
                    .text()
                    .split_whitespace()
                    .map(str::to_lowercase)
                    .collect();
                list.look_through(cx);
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
            scope: None,
            threads: Vec::new(),
            search,
            words: Vec::new(),
            saying: Vec::new(),
            looking: None,
            shown: None,
            loading: None,
            items: Vec::new(),
            lines: ListState::new(0, ListAlignment::Top, px(ROW * 4.)),
            offset: 0,
            menu: None,
            naming: None,
            trouble: None,
            _search_events: events,
        }
    }

    /// Every conversation, newest first after the pinned.
    pub fn threads(&self) -> &[ThreadSummary] {
        &self.threads
    }

    /// The day conversation `id` began, as the list heads it.
    pub fn began(&self, id: i64) -> Option<String> {
        let thread = self.threads.iter().find(|t| t.id == id)?;
        Some(units::day_heading(self.day_of(thread), self.today()))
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
                cx.emit(ConversationEvent::Read);
                cx.notify();
            })
            // The window closed meanwhile.
            .ok();
        }));
    }

    /// Finds the conversations that say the search's words; those of
    /// before stay listed until then.
    fn look_through(&mut self, cx: &Context<Self>) {
        if self.words.is_empty() {
            self.saying.clear();
            self.looking = None;
            return;
        }
        // The store's job owns its copies.
        let (Some((connection, database)), words) = (self.scope.clone(), self.words.clone()) else {
            return;
        };
        let asked = cx.global::<Local>().ask(move |store| {
            let scope = Scope {
                connection: &connection,
                database: &database,
            };
            // Unread, their names are still searched.
            store.threads_saying(scope, &words).unwrap_or_default()
        });
        self.looking = Some(cx.spawn(async move |this, cx| {
            let saying = asked.await.unwrap_or_default();
            this.update(cx, |list, cx| {
                list.saying = saying;
                list.looking = None;
                list.regroup();
                cx.notify();
            })
            // The window closed meanwhile.
            .ok();
        }));
    }

    /// Types `words` in the search, for tests.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn search_for(&self, words: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.search.read(cx).focus_handle(cx).focus(window, cx);
        self.search.update(cx, |field, cx| {
            field.set_text(words, cx);
            cx.emit(FieldEvent::Changed);
        });
    }

    /// The words searched for, where conversation `id` was found by what
    /// was said in it and not by its name alone.
    pub(super) fn searched(&self, id: i64, cx: &App) -> Option<String> {
        self.saying
            .contains(&id)
            .then(|| self.search.read(cx).text().trim().to_owned())
            .filter(|words| !words.is_empty())
    }

    /// Whether the search keeps conversation `thread`: every word of it
    /// in its name, in any case, or said in it.
    fn matches(&self, thread: &ThreadSummary) -> bool {
        if !self.words.is_empty() && self.saying.contains(&thread.id) {
            return true;
        }
        let title = thread.title.to_lowercase();
        self.words.iter().all(|word| title.contains(word.as_str()))
    }

    /// The day `thread` began, on this Mac's clock.
    fn day_of(&self, thread: &ThreadSummary) -> i64 {
        (seconds(thread.started_at) + self.offset).div_euclid(DAY)
    }

    fn today(&self) -> i64 {
        (seconds(SystemTime::now()) + self.offset).div_euclid(DAY)
    }

    /// Puts a heading before the pinned ones and before each day's first
    /// conversation, newest day first, keeping those the search matches.
    fn regroup(&mut self) {
        let today = self.today();
        let mut items = Vec::with_capacity(self.threads.len() + 8);
        let mut last = None;
        for (index, thread) in self.threads.iter().enumerate() {
            if !self.matches(thread) {
                continue;
            }
            // `None` heads the pinned ones, whatever their day.
            let group = (!thread.pinned).then(|| self.day_of(thread));
            if last != Some(group) {
                items.push(Item::Day(group.map_or_else(
                    || "Pinned".into(),
                    |day| units::day_heading(day, today).into(),
                )));
                last = Some(group);
            }
            items.push(Item::Thread(index));
        }
        self.items = items;
        self.lines.reset(self.items.len());
    }

    /// When `thread` began, where another is called the same: nothing else
    /// tells them apart.
    fn asked_at(&self, thread: &ThreadSummary) -> Option<String> {
        let alike = |other: &ThreadSummary| other.id != thread.id && other.title == thread.title;
        self.threads
            .iter()
            .any(alike)
            .then(|| super::moving::clock(thread.started_at, self.offset))
            .flatten()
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
            let done = store.forget_thread(id);
            store.noted(done);
        });
        cx.background_spawn(asked).detach();
        cx.notify();
    }

    /// Changes conversation `id` here, then in Sequelizer's file, and
    /// reads the list again in its new order.
    fn change(
        &mut self,
        write: impl FnOnce(&mut sequelizer_store::Store) + Send + 'static,
        cx: &Context<Self>,
    ) {
        cx.global::<Local>().send(write);
        self.reload(cx);
    }

    /// Pins conversation `id` to the top, or lets it go.
    fn pin(&mut self, id: i64, pinned: bool, cx: &mut Context<Self>) {
        self.menu = None;
        self.change(
            move |store| {
                // Left as it was, the list says so when it is read again.
                let done = store.pin_thread(id, pinned);
                store.noted(done);
            },
            cx,
        );
        cx.notify();
    }

    /// Opens conversation `id`'s name to be typed over, in its place.
    fn rename(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        let Some(thread) = self.threads.iter().find(|t| t.id == id) else {
            return;
        };
        let field = cx.new(|cx| TextField::new(&thread.title, cx));
        let events = cx.subscribe(&field, |list, _, event: &FieldEvent, cx| {
            if matches!(event, FieldEvent::Submit) {
                list.named(cx);
            }
        });
        field.read(cx).focus_handle(cx).focus(window, cx);
        self.naming = Some((id, field, events));
        cx.notify();
    }

    /// ↵ in the name's field: kept, unless it is blank.
    fn named(&mut self, cx: &mut Context<Self>) {
        let Some((id, field, _)) = self.naming.take() else {
            return;
        };
        let title: Box<str> = field.read(cx).text().trim().into();
        if !title.is_empty() {
            if let Some(thread) = self.threads.iter_mut().find(|t| t.id == id) {
                // Shown at once; the store's job keeps the other copy.
                thread.title.clone_from(&title);
            }
            self.change(
                move |store| {
                    // A name not written comes back as it was.
                    let done = store.rename_thread(id, &title);
                    store.noted(done);
                },
                cx,
            );
        }
        cx.notify();
    }

    /// Writes conversation `id` to a Markdown file the person chooses.
    fn save(&mut self, id: i64, cx: &mut Context<Self>) {
        self.menu = None;
        self.trouble = None;
        cx.notify();
        let Some(thread) = self.threads.iter().find(|t| t.id == id) else {
            return;
        };
        // The file's job owns its copy.
        let title = thread.title.clone();
        let asked = cx.prompt_for_new_path(&super::table::downloads(), Some(&file_name(&title)));
        cx.spawn(async move |this, cx| {
            let path = match asked.await {
                Ok(Ok(Some(path))) => path,
                // Cancelled.
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(error)) => {
                    this.update(cx, |list, cx| {
                        list.trouble = Some(format!("The save panel failed: {error}").into());
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            let Ok(writing) = this.update(cx, |_, cx| {
                cx.global::<Local>().ask(move |store| {
                    let turns = store.thread(id).map_err(|error| error.to_string())?;
                    write_whole(&path, markdown(&title, &turns).as_bytes())
                        .map_err(|error| error.to_string())
                })
            }) else {
                return;
            };
            if let Some(Err(error)) = writing.await {
                this.update(cx, |list, cx| {
                    list.trouble = Some(format!("The conversation wasn't written: {error}").into());
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// Line `line` of the list: a heading or a conversation.
    fn line(&self, line: usize, view: &Entity<Self>, palette: &Palette) -> gpui::AnyElement {
        match self.items.get(line) {
            Some(Item::Day(heading)) => div()
                .px(px(S3))
                .pt(px(S3))
                .pb(px(S1))
                .caption()
                .text_color(rgb(palette.muted))
                .child(heading.clone())
                .into_any_element(),
            Some(Item::Thread(index)) => match (self.threads.get(*index), &self.naming) {
                (Some(thread), Some((id, field, _))) if thread.id == *id => {
                    naming_row(field, view).into_any_element()
                }
                (Some(thread), _) => {
                    let open = self.menu.is_some_and(|(id, _)| id == thread.id);
                    let shown = self.shown == Some(thread.id);
                    row(
                        thread,
                        *index,
                        (shown, open),
                        self.asked_at(thread),
                        view,
                        palette,
                    )
                }
                (None, _) => div().into_any_element(),
            },
            None => div().into_any_element(),
        }
    }

    /// What can be done with the conversation whose menu is open.
    fn menu(&self, palette: &Palette, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let (id, at) = self.menu?;
        let pinned = self.threads.iter().find(|t| t.id == id)?.pinned;
        let pin = if pinned { "Unpin" } else { "Pin to the top" };
        let row = |name: &'static str, label: &'static str| {
            menu_row(name, label, None, true, palette).debug_selector(move || name.to_owned())
        };
        Some(deferred(
            anchored().position(at).snap_to_window().child(
                menu_panel(palette)
                    .occlude()
                    .on_mouse_down_out(cx.listener(|list, _, _, cx| {
                        list.menu = None;
                        cx.notify();
                    }))
                    .child(row("conversation-rename", "Rename").on_click(
                        cx.listener(move |list, _, window, cx| list.rename(id, window, cx)),
                    ))
                    .child(
                        row("conversation-pin", pin)
                            .on_click(cx.listener(move |list, _, _, cx| list.pin(id, !pinned, cx))),
                    )
                    .child(
                        row("conversation-save", "Save as Markdown…")
                            .on_click(cx.listener(move |list, _, _, cx| list.save(id, cx))),
                    )
                    .child(menu_rule(palette))
                    .child(
                        row("conversation-delete", "Delete")
                            .text_color(rgb(palette.danger))
                            .on_click(cx.listener(move |list, _, _, cx| {
                                list.menu = None;
                                list.forget(id, cx);
                            })),
                    ),
            ),
        ))
    }

    /// The search, and New beside it.
    fn head(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        div()
            .flex_none()
            .px(px(S2))
            .pt(px(S3))
            .pb(px(S1))
            .flex()
            .items_center()
            .gap(px(S1))
            // An entity handle is a cheap reference.
            .child(div().flex_1().min_w_0().child(self.search.clone()))
            .child(
                icon_button("conversation-new", Icon::Plus, palette.muted, palette)
                    .debug_selector(|| "conversation-new".to_owned())
                    .tooltip(tip("New conversation", None))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ConversationEvent::New))),
            )
    }

    /// Why nothing is listed.
    fn nothing(&self, palette: &Palette) -> Div {
        let said = match (&self.scope, &self.loading) {
            (_, Some(_)) => "",
            (Some(_), None) if self.looking.is_some() => "",
            (Some(_), None) if !self.words.is_empty() => "No conversation has every word of that.",
            _ => "Conversations you have about this database will be listed here.",
        };
        div()
            .px(px(S4))
            .pt(px(S2))
            .small()
            .text_color(rgb(palette.muted))
            .child(said)
    }
}

fn seconds(at: SystemTime) -> i64 {
    at.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|since| i64::try_from(since.as_secs()).ok())
        .unwrap_or(0)
}

/// A file's name from a conversation's: what every disk takes, not long.
fn file_name(title: &str) -> String {
    let plain: String = title
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .take(60)
        .collect();
    let words: Vec<&str> = plain.split_whitespace().collect();
    if words.is_empty() {
        "Conversation.md".to_owned()
    } else {
        format!("{}.md", words.join(" "))
    }
}

/// A conversation as Markdown: its name, then each question over its
/// answer, whose SQL is already fenced.
fn markdown(title: &str, turns: &[ThreadTurn]) -> String {
    turns.iter().fold(format!("# {title}\n"), |mut text, turn| {
        // Writing to a string can't fail.
        write!(
            text,
            "\n## {}\n\n{}\n",
            turn.question.trim(),
            turn.answer.trim()
        )
        .ok();
        text
    })
}

/// A conversation's name being typed: ↵ keeps it, esc or a click
/// elsewhere leaves it as it was.
fn naming_row(field: &Entity<TextField>, view: &Entity<ConversationList>) -> impl IntoElement {
    // Handles on the view, for the ways out; cheap.
    let (left, escaped) = (view.clone(), view.clone());
    let leave = |view: &Entity<ConversationList>, cx: &mut App| {
        view.update(cx, |list, cx| {
            list.naming = None;
            cx.notify();
        });
    };
    div()
        .h(px(ROW))
        .px(px(S2))
        .flex()
        .items_center()
        .on_mouse_down_out(move |_, _, cx| leave(&left, cx))
        .capture_key_down(move |event, _, cx| {
            if event.keystroke.key == "escape" {
                leave(&escaped, cx);
                cx.stop_propagation();
            }
        })
        .child(div().flex_1().min_w_0().child(field.clone()))
}

/// One conversation: its name, and its menu under the pointer.
fn row(
    thread: &ThreadSummary,
    index: usize,
    (shown, menu_open): (bool, bool),
    asked_at: Option<String>,
    view: &Entity<ConversationList>,
    palette: &Palette,
) -> gpui::AnyElement {
    let id = thread.id;
    // Handles on the view, for the clicks; cheap.
    let (open, right, more) = (view.clone(), view.clone(), view.clone());
    let show_menu = move |view: &Entity<ConversationList>, at: Point<Pixels>, cx: &mut App| {
        view.update(cx, |list, cx| {
            list.menu = Some((id, at));
            cx.notify();
        });
    };
    let group: SharedString = format!("conversation-{index}").into();
    div()
        .h(px(ROW))
        .w_full()
        .px(px(S2))
        .py(px(1.))
        .child(
            div()
                .id(index)
                .debug_selector(move || format!("conversation-{index}"))
                .group(group.clone())
                .size_full()
                .min_w_0()
                .overflow_hidden()
                .pl(px(S2))
                .pr(px(HAIR))
                .flex()
                .items_center()
                .gap(px(S1))
                .rounded(px(RADIUS))
                .cursor_pointer()
                .when(shown, |d| d.bg(rgb(palette.chip)).medium())
                .when(!shown, |d| d.hover(|s| s.bg(rgb(palette.hover_side))))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(rgb(palette.tree_text))
                        // Drawn text owns its string.
                        .child(thread.title.to_string()),
                )
                .children(asked_at.map(|at| {
                    div()
                        .flex_none()
                        .caption()
                        .tabular()
                        .text_color(rgb(palette.muted))
                        .child(at)
                }))
                .child(
                    div()
                        .flex_none()
                        // Its room is kept, so the name never moves.
                        .when(!menu_open, |d| {
                            d.invisible().group_hover(group, Styled::visible)
                        })
                        .child(
                            icon_button(
                                ("conversation-more", index),
                                Icon::More,
                                palette.muted,
                                palette,
                            )
                            .on_click(move |event, _, cx: &mut App| {
                                cx.stop_propagation();
                                show_menu(&more, event.position(), cx);
                            }),
                        ),
                )
                .on_mouse_down(MouseButton::Right, move |event: &MouseDownEvent, _, cx| {
                    show_menu(&right, event.position, cx);
                })
                .on_click(move |_, _, cx: &mut App| {
                    open.update(cx, |_, cx| cx.emit(ConversationEvent::Open(id)));
                }),
        )
        .into_any_element()
}

impl Render for ConversationList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let base = div()
            .size_full()
            .flex()
            .flex_col()
            .text_color(rgb(palette.tree_text))
            .body()
            .child(self.head(palette, cx))
            .children(self.trouble.clone().map(|said| {
                div()
                    .px(px(S3))
                    .py(px(S1))
                    .caption()
                    .text_color(rgb(palette.danger))
                    .child(said)
            }));
        if self.items.is_empty() {
            return base.child(self.nothing(palette));
        }
        let view = cx.entity();
        base.child(
            list(self.lines.clone(), move |line, _, cx| {
                view.read(cx).line(line, &view, theme::palette(cx))
            })
            .flex_1(),
        )
        .children(self.menu(palette, cx))
    }
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use gpui::{TestAppContext, VisualTestContext};
    use sequelizer_store::{Scope, ThreadSummary};

    use super::{ConversationList, Item, file_name, markdown};
    use crate::local::Local;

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
        let (list, cx) = cx.add_window_view(|_, cx| ConversationList::new(cx));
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

        // Nothing else is called the same: neither needs a time.
        list.read_with(cx, |l, _| {
            assert_eq!(l.asked_at(&l.threads[0]), None);
            let twin = ThreadSummary {
                id: -1,
                started_at: SystemTime::now(),
                title: l.threads[0].title.clone(),
                turns: 1,
                pinned: false,
            };
            assert!(l.asked_at(&twin).is_some());
        });

        // The search keeps those with every word, in any case.
        let search = list.read_with(cx, |l, _| l.search.clone());
        search.update(cx, |field, cx| field.set_text("ORDERS late", cx));
        cx.run_until_parked();
        assert_eq!(titles(&list, cx), ["Which orders are late?"]);
        search.update(cx, |field, cx| field.set_text("", cx));
        cx.run_until_parked();

        // Pinned, the older one leads; named, it keeps its new name.
        let older = list.read_with(cx, |l, _| l.threads[1].id);
        list.update(cx, |list, cx| list.pin(older, true, cx));
        settle(cx, |cx| list.read_with(cx, |l, _| l.threads[0].pinned));
        list.read_with(cx, |l, _| {
            assert!(matches!(&l.items[0], Item::Day(head) if head.as_ref() == "Pinned"));
            assert!(matches!(&l.items[2], Item::Day(head) if head.as_ref() == "Today"));
        });
        list.update_in(cx, |list, window, cx| list.rename(older, window, cx));
        let field = list.read_with(cx, |l, _| l.naming.as_ref().unwrap().1.clone());
        field.update(cx, |field, cx| field.set_text(" Late orders ", cx));
        list.update(cx, |list, cx| {
            list.named(cx);
            list.pin(older, false, cx);
        });
        settle(cx, |cx| list.read_with(cx, |l, _| !l.threads[0].pinned));
        assert_eq!(
            titles(&list, cx),
            ["Who can read customers?", "Late orders"]
        );

        // Forgotten, it is gone here and from the file.
        let id = list.read_with(cx, |l, _| l.threads[0].id);
        list.update(cx, |list, cx| list.forget(id, cx));
        assert_eq!(titles(&list, cx), ["Late orders"]);
        list.update(cx, |list, cx| list.reload(cx));
        settle(cx, |cx| list.read_with(cx, |l, _| l.loading.is_none()));
        assert_eq!(titles(&list, cx), ["Late orders"]);
    }

    #[test]
    fn a_conversation_is_written_as_markdown_under_a_safe_name() {
        let turn = sequelizer_store::ThreadTurn {
            question: "How many?".into(),
            steps: Vec::new(),
            answer: "12.\n\n```sql\nSELECT 12\n```".into(),
            model: "ollama/any".into(),
            input_tokens: None,
            output_tokens: None,
            cost_usd: None,
            query: None,
            about: None,
            aside: false,
        };
        assert_eq!(
            markdown("Orders", &[turn]),
            "# Orders\n\n## How many?\n\n12.\n\n```sql\nSELECT 12\n```\n"
        );
        assert_eq!(
            file_name("Why/did: refunds jump?"),
            "Why did refunds jump.md"
        );
        assert_eq!(file_name("../?"), "Conversation.md");
    }
}
