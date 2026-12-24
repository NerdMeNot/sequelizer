//! Converse: conversations about the database as a page of their own (the
//! Converse boards). The conversations are listed beside the rail; the one
//! shown runs down a centred column, its answers live previews with their
//! own ways on; what it made is listed at the right. Before the first
//! question it is that question, large, or who answers when no model does.
//!
//! It draws the panel's own `Assistant`: asking here asks there. Tables
//! are added to a question by name, and only those go with it: what is
//! open in Work isn't looked at from here.

use gpui::{
    AnyElement, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, FollowMode,
    IntoElement, ListAlignment, ListOffset, ListState, ParentElement, Render, SharedString,
    Stateful, Styled, Subscription, Window, anchored, deferred, div, prelude::*, px, rgb,
};
use sequelizer_context::Part;

use super::ask::view::{asked, mark_of, title_of};
use super::ask::{Asking, Phase};
use sequelizer_engine::AiAccess;

use super::controls::{Controls, ControlsEvent};
use super::describe::Ended;
use super::view::{composer_frame, turn_view};
use super::{Assistant, AssistantEvent, Chip, Turn};
use crate::assets::Icon;
use crate::field::{FieldEvent, TextField};
use crate::settings::Page;
use crate::shell::conversations::ConversationList;
use crate::theme::size::{ICON, ICON_SMALL, RADIUS, RADIUS_LARGE, S1, S2, S3, S4, S6};
use crate::theme::ty::Type;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, icon, menu_panel, tip};
use crate::units;

/// The conversations' list.
const LIST: f32 = 236.;
/// What the conversation made, at the right, in a window wide enough.
const MADE: f32 = 240.;
const MADE_FROM: f32 = 1_120.;
/// The conversation's column: centred, wide enough for a chart and a
/// query, narrow enough that a line of prose reads in one sweep.
const READING: f32 = 760.;
/// The column a new conversation starts in.
const STARTING: f32 = 640.;
/// Tables listed while one is looked for.
const FOUND: usize = 8;
/// Tables a question may take with it: more says nothing the catalog
/// doesn't.
const ATTACHED: usize = 6;

pub enum ConverseEvent {
    /// The tables added to the question changed.
    Attached,
    /// What the AI may do on this saved connection, as it is kept now.
    Access(AiAccess),
}

/// Looking for a table to add.
struct Finding {
    field: Entity<TextField>,
    _events: Subscription,
}

pub struct ConverseView {
    assistant: Entity<Assistant>,
    conversations: Entity<ConversationList>,
    /// The turns: drawn only where in view, following the newest words
    /// while the person is at the end.
    list: ListState,
    following: bool,
    /// The first and newest turns' ids when last drawn: another
    /// conversation opened in its place is measured afresh, another
    /// version of the newest turn again.
    first: Option<u64>,
    newest: Option<u64>,
    /// The tables added to the next question, `schema.table`.
    attached: Vec<Box<str>>,
    /// The query it is about, by its tab's name, when Ask about it on a
    /// query tab began it.
    query: Option<(SharedString, Chip)>,
    finding: Option<Finding>,
    /// The model, what it may do here, and who answers.
    controls: Entity<Controls>,
    /// The controls closed: typing goes back to the question box when
    /// next drawn.
    refocus: bool,
    /// `SEQUELIZER_DEV_CONTROLS`, until it is opened.
    dev_controls: Option<String>,
    _controls: Subscription,
    _assistant: Subscription,
}

impl EventEmitter<ConverseEvent> for ConverseView {}

/// One thing that goes with the question, taken off by pressing it.
fn attached(mark: Icon, ink: u32, name: String, palette: &Palette) -> Stateful<Div> {
    let id = SharedString::from(format!("detach-{name}"));
    let selector = id.to_string();
    div()
        .id(id)
        .debug_selector(move || selector)
        .h(px(22.))
        .px(px(S2))
        .flex()
        .items_center()
        .gap(px(S1))
        .rounded(px(RADIUS))
        .bg(rgb(palette.chip))
        .small()
        .cursor_pointer()
        .child(icon(mark, ICON_SMALL, ink))
        .child(name)
        .child(icon(Icon::Close, ICON_SMALL, palette.muted))
}

/// One thing a conversation made: the turn it is in, its mark, its name
/// and what became of it.
struct Made {
    turn: usize,
    mark: Icon,
    name: String,
    said: String,
}

impl ConverseView {
    pub fn new(
        assistant: Entity<Assistant>,
        conversations: Entity<ConversationList>,
        cx: &mut Context<Self>,
    ) -> Self {
        let observed = cx.observe(&assistant, |_, _, cx| cx.notify());
        let list = ListState::new(0, ListAlignment::Top, px(800.));
        list.set_follow_mode(FollowMode::Tail);
        let this = cx.entity().downgrade();
        list.set_scroll_handler(move |event, _, cx| {
            let following = event.is_following_tail;
            this.update(cx, |view, cx| {
                if view.following != following {
                    view.following = following;
                    cx.notify();
                }
            })
            .ok();
        });
        let controls = cx.new(Controls::new);
        let changes = cx.subscribe(&controls, |view, _, event: &ControlsEvent, cx| {
            match event {
                ControlsEvent::Changed => view
                    .assistant
                    .update(cx, |assistant, cx| assistant.rules_changed(cx)),
                ControlsEvent::Access(access) => cx.emit(ConverseEvent::Access(*access)),
                ControlsEvent::Closed => view.refocus = true,
            }
            cx.notify();
        });
        Self {
            assistant,
            conversations,
            list,
            following: true,
            first: None,
            newest: None,
            attached: Vec::new(),
            query: None,
            finding: None,
            controls,
            refocus: false,
            dev_controls: std::env::var("SEQUELIZER_DEV_CONTROLS").ok(),
            _controls: changes,
            _assistant: observed,
        }
    }

    /// Puts right what stopped an answer: the model, or who answers.
    pub fn settle(&self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        // The controls' own copy.
        let place = self.assistant.read(cx).place.clone();
        self.controls.update(cx, |controls, cx| match page {
            Page::Pick(_) => controls.models(place.as_ref(), window, cx),
            Page::Access | Page::Privacy => controls.toggle(place.as_ref(), cx),
            Page::Provider(vendor) => controls.keys(place.as_ref(), Some(vendor), window, cx),
            _ => controls.keys(place.as_ref(), None, window, cx),
        });
    }

    #[cfg(all(test, feature = "server-tests"))]
    pub const fn controls(&self) -> &Entity<Controls> {
        &self.controls
    }

    /// `SEQUELIZER_DEV_CONTROLS=panel|models|keys|key:<vendor>|add|reads|rows`
    /// opens the controls there; `reads` and `rows` ask for that.
    fn dev_controls(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.assistant.read(cx).rules.is_none() {
            return;
        }
        let Some(what) = self.dev_controls.take() else {
            return;
        };
        cx.defer_in(window, move |view, window, cx| {
            // The controls' own copy.
            let place = view.assistant.read(cx).place.clone();
            view.controls.update(cx, |controls, cx| {
                controls.dev_show(&what, place.as_ref(), window, cx);
            });
        });
    }

    /// Opens the controls over the question box, or puts them away.
    fn control(&self, cx: &mut Context<Self>) {
        // The controls' own copy.
        let place = self.assistant.read(cx).place.clone();
        self.controls
            .update(cx, |controls, cx| controls.toggle(place.as_ref(), cx));
    }

    /// What goes with the question asked here: the query it is about and
    /// the tables added to it.
    pub fn tray(&self) -> Vec<Chip> {
        self.attached
            .iter()
            .map(|table| Chip {
                label: "Table",
                // The assistant's own copy.
                text: table.clone(),
                sql: false,
            })
            // The assistant's own copy.
            .chain(self.query.as_ref().map(|(_, sql)| sql.clone()))
            .collect()
    }

    /// Nothing goes with the next question: a conversation was left.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.finding = None;
        if !self.attached.is_empty() || self.query.is_some() {
            self.attached.clear();
            self.query = None;
            cx.emit(ConverseEvent::Attached);
        }
        cx.notify();
    }

    /// Adds a table to the question being written.
    pub(in crate::shell) fn attach(
        &mut self,
        table: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finding = None;
        if self.attached.len() < ATTACHED && !self.attached.iter().any(|t| **t == *table) {
            self.attached.push(table.into());
            cx.emit(ConverseEvent::Attached);
        }
        self.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// The next question is about this query, called `name` in its tab.
    pub(in crate::shell) fn attach_query(
        &mut self,
        name: SharedString,
        sql: Chip,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.query = Some((name, sql));
        cx.emit(ConverseEvent::Attached);
        self.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn detach_query(&mut self, cx: &mut Context<Self>) {
        self.query = None;
        cx.emit(ConverseEvent::Attached);
        cx.notify();
    }

    fn detach(&mut self, table: &str, cx: &mut Context<Self>) {
        self.attached.retain(|t| **t != *table);
        cx.emit(ConverseEvent::Attached);
        cx.notify();
    }

    /// Opens the box a table is looked for in, or closes it.
    fn find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.finding.take().is_some() {
            self.focus_handle(cx).focus(window, cx);
            cx.notify();
            return;
        }
        let field = cx.new(|cx| TextField::new("", cx).with_placeholder("Find a table"));
        let events = cx.subscribe_in(&field, window, |view, _, event, window, cx| match event {
            FieldEvent::Changed => cx.notify(),
            // ↵ adds the first one listed.
            FieldEvent::Submit => {
                if let Some(first) = view.found(cx).first() {
                    view.attach(first, window, cx);
                }
            }
        });
        field.read(cx).focus_handle(cx).focus(window, cx);
        self.finding = Some(Finding {
            field,
            _events: events,
        });
        cx.notify();
    }

    /// The first tables whose names hold what is typed, those not added
    /// yet.
    fn found(&self, cx: &Context<Self>) -> Vec<Box<str>> {
        let Some(finding) = &self.finding else {
            return Vec::new();
        };
        let typed = finding.field.read(cx).text().trim().to_lowercase();
        self.assistant
            .read(cx)
            .catalog
            .tables()
            .iter()
            .map(|table| format!("{}.{}", table.name.schema, table.name.table))
            .filter(|name| name.to_lowercase().contains(&typed))
            .filter(|name| !self.attached.iter().any(|t| **t == **name))
            .take(FOUND)
            .map(String::into_boxed_str)
            .collect()
    }

    /// Back to the newest words, following them again.
    fn follow(&mut self, cx: &mut Context<Self>) {
        self.list.set_follow_mode(FollowMode::Tail);
        self.following = true;
        cx.notify();
    }

    /// Turn `turn` at the top of the page.
    fn show_turn(&mut self, turn: usize, cx: &mut Context<Self>) {
        self.list.set_follow_mode(FollowMode::Normal);
        self.following = false;
        self.list.scroll_to(ListOffset {
            item_ix: turn,
            offset_in_item: px(0.),
        });
        cx.notify();
    }

    /// The turns, each in the centred column.
    fn conversation(&self, cx: &Context<Self>) -> impl IntoElement {
        gpui::list(
            self.list.clone(),
            cx.processor(|view, index: usize, _, cx| {
                let palette = theme::palette(cx);
                let assistant = view.assistant.read(cx);
                let this = view.assistant.downgrade();
                let runnable = assistant.may_run(cx);
                let last = assistant.turns.len().saturating_sub(1);
                let began = (index == 0).then(|| view.began(cx)).flatten();
                let row = assistant
                    .turns
                    .get(index)
                    .map(|turn| turn_view(assistant, &this, index, turn, palette, true, runnable));
                column(READING)
                    .pt(px(if index == 0 { S4 } else { 0. }))
                    .pb(px(if index == last { S4 } else { 32. }))
                    .children(began.map(|began| {
                        div()
                            .pb(px(S3))
                            .caption()
                            .text_color(rgb(palette.muted))
                            .child(began)
                    }))
                    .children(row)
                    .map(centred)
                    .into_any_element()
            }),
        )
        .size_full()
    }

    /// Over a conversation opened from the list: when it was, as its
    /// answers are from then.
    fn began(&self, cx: &Context<Self>) -> Option<String> {
        let assistant = self.assistant.read(cx);
        assistant.turns.first().filter(|turn| turn.earlier)?;
        let day = self.conversations.read(cx).began(assistant.thread()?)?;
        Some(format!("{day} · the answers are as they were then"))
    }

    /// The question box, and what goes with it.
    fn composer(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let palette = theme::palette(cx);
        let above = self
            .assistant
            .update(cx, |assistant, cx| assistant.over_composer(palette, cx));
        let tables = self.attached.iter().map(|table| {
            let gone = table.clone();
            attached(Icon::Table, palette.kinds.table, table.to_string(), palette)
                .on_click(cx.listener(move |view, _, _, cx| view.detach(&gone, cx)))
        });
        let query = self.query.as_ref().map(|(name, _)| {
            attached(Icon::Code, palette.muted, name.to_string(), palette)
                .on_click(cx.listener(|view, _, _, cx| view.detach_query(cx)))
        });
        let chips = (!self.attached.is_empty() || query.is_some()).then(|| {
            div()
                .flex()
                .flex_wrap()
                .gap(px(S1))
                .children(query)
                .children(tables)
        });
        let assistant = self.assistant.read(cx);
        let focused = assistant.focus_handle(cx).is_focused(window);
        let add = div()
            .relative()
            .child(
                Button::new("converse-add", "Add a table")
                    .kind(Kind::Quiet)
                    .icon(Icon::At)
                    .small()
                    .render(palette)
                    .debug_selector(|| "converse-add".to_owned())
                    .on_click(cx.listener(|view, _, window, cx| view.find(window, cx))),
            )
            .children(self.finder(palette, cx));
        let foot = div()
            .relative()
            .flex()
            .items_center()
            .gap(px(S2))
            .pl(px(S1))
            .pr(px(S1 + 2.))
            .pb(px(S1 + 2.))
            .child(add)
            .child(div().flex_1())
            .child(
                assistant
                    .reach(palette)
                    .on_click(cx.listener(|view, _, _, cx| view.control(cx))),
            )
            .child(
                assistant
                    .model_button(palette)
                    .on_click(cx.listener(|view, _, _, cx| view.control(cx))),
            )
            .children(self.panel(cx));
        let input = assistant.composer.clone();
        let send = self
            .assistant
            .update(cx, |assistant, cx| assistant.send(palette, cx));
        div().flex().flex_col().gap(px(S1 + 2.)).child(above).child(
            composer_frame(focused, palette)
                .children(chips.map(|chips| chips.px(px(S3)).pt(px(S2))))
                .child(div().px(px(S3)).pt(px(S2 + 2.)).pb(px(S1)).child(input))
                .child(foot.child(send)),
        )
    }

    /// The controls, over the buttons that open them.
    fn panel(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        (!self.controls.read(cx).is_dialog()).then(|| {
            div().absolute().top_0().right_0().child(deferred(
                anchored()
                    .anchor(gpui::Anchor::BottomRight)
                    .snap_to_window()
                    // Entity handles are cheap references.
                    .child(div().pb(px(S1)).child(self.controls.clone())),
            ))
        })
    }

    /// The tables that may be added, over the button that asked.
    fn finder(&self, palette: &Palette, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let finding = self.finding.as_ref()?;
        let found = self.found(cx);
        let none = found.is_empty();
        let hover = palette.hover;
        let rows = found.into_iter().enumerate().map(|(at, table)| {
            let label = SharedString::from(table.to_string());
            div()
                .id(("converse-found", at))
                .debug_selector(move || format!("converse-found-{at}"))
                .h(px(28.))
                .px(px(S2))
                .flex()
                .items_center()
                .gap(px(S2))
                .rounded(px(RADIUS))
                .cursor_pointer()
                // The first is what ↵ adds.
                .when(at == 0, |d| d.bg(rgb(palette.chip)))
                .hover(move |s| s.bg(rgb(hover)))
                .child(icon(Icon::Table, ICON_SMALL, palette.kinds.table))
                .child(div().flex_1().min_w_0().truncate().child(label))
                .on_click(cx.listener(move |view, _, window, cx| view.attach(&table, window, cx)))
        });
        let field = finding.field.clone();
        Some(deferred(
            anchored()
                .anchor(gpui::Anchor::BottomLeft)
                .snap_to_window()
                .child(
                    menu_panel(palette)
                        .occlude()
                        .w(px(300.))
                        .mb(px(S1))
                        .on_mouse_down_out(cx.listener(|view, _, _, cx| {
                            view.finding = None;
                            cx.notify();
                        }))
                        .capture_key_down(cx.listener(
                            |view, event: &gpui::KeyDownEvent, window, cx| {
                                if event.keystroke.key == "escape" {
                                    view.find(window, cx);
                                    cx.stop_propagation();
                                }
                            },
                        ))
                        .child(div().p(px(S1)).child(field))
                        .children(rows)
                        .when(none, |d| {
                            d.child(
                                div()
                                    .p(px(S2))
                                    .small()
                                    .text_color(rgb(palette.muted))
                                    .child("No other table has that in its name."),
                            )
                        }),
                ),
        ))
    }

    /// Before the first question: it, large, and a few to start from; or
    /// who answers, when no model does.
    fn beginning(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let palette = theme::palette(cx);
        let page = |inner: Div| {
            div()
                .id("converse-beginning")
                .size_full()
                .overflow_y_scroll()
                .child(
                    div()
                        .min_h_full()
                        .flex()
                        .flex_col()
                        .justify_center()
                        .py(px(S6))
                        .child(centred(inner)),
                )
                .into_any_element()
        };
        let assistant = self.assistant.read(cx);
        if let Some((setup, _)) = &assistant.setup {
            // Entity handles are cheap references.
            return page(column(STARTING).child(setup.clone()));
        }
        let title = assistant.place.as_ref().map_or_else(
            || "Connect to a database to ask about it.".to_owned(),
            |place| format!("What do you want to know about {}?", place.database),
        );
        let starters = assistant.first_questions();
        let cards = starters.into_iter().enumerate().map(|(at, question)| {
            let asked = question.clone();
            let hover = palette.hover;
            div()
                .id(("converse-starter", at))
                .debug_selector(move || format!("converse-starter-{at}"))
                .px(px(S3))
                .py(px(S2 + 2.))
                .flex()
                .items_center()
                .gap(px(S2))
                .rounded(px(RADIUS_LARGE))
                .border_1()
                .border_color(rgb(palette.line))
                .bg(rgb(palette.work))
                .cursor_pointer()
                .hover(move |s| s.bg(rgb(hover)))
                .child(icon(Icon::Chat, ICON, palette.muted))
                .child(div().flex_1().min_w_0().child(question))
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.assistant.update(cx, |_, cx| {
                        cx.emit(AssistantEvent::Ask(asked.as_ref().into()));
                    });
                }))
        });
        let cards = div().flex().flex_col().gap(px(S2)).children(cards);
        page(
            column(STARTING)
                .flex()
                .flex_col()
                .gap(px(S4))
                .child(div().headline().child(title))
                .child(self.composer(window, cx))
                .child(cards),
        )
    }

    /// A round button over the conversation's foot while scrolled up.
    fn jump(cx: &Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let hover = palette.hover;
        div()
            .absolute()
            .bottom(px(S3))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                div()
                    .id("converse-jump")
                    .size(px(30.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .border_1()
                    .border_color(rgb(palette.border))
                    .bg(rgb(palette.work))
                    .shadow_md()
                    .cursor_pointer()
                    .hover(move |d| d.bg(rgb(hover)))
                    .tooltip(tip("Jump to the newest", None))
                    .child(icon(Icon::ArrowDown, ICON_SMALL, palette.work_text))
                    .on_click(cx.listener(|view, _, _, cx| view.follow(cx))),
            )
    }

    /// What this conversation made, each a press away.
    fn made(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let made = made(&self.assistant.read(cx).turns);
        let none = made.is_empty();
        let hover = palette.hover;
        let rows = made.into_iter().enumerate().map(|(at, one)| {
            let turn = one.turn;
            div()
                .id(("converse-made", at))
                .debug_selector(move || format!("converse-made-{at}"))
                .p(px(S2))
                .flex()
                .items_start()
                .gap(px(S2))
                .rounded(px(RADIUS))
                .cursor_pointer()
                .hover(move |s| s.bg(rgb(hover)))
                .child(div().pt(px(1.)).child(icon(one.mark, ICON, palette.muted)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().child(one.name))
                        .child(
                            div()
                                .caption()
                                .tabular()
                                .text_color(rgb(palette.muted))
                                .child(one.said),
                        ),
                )
                .on_click(cx.listener(move |view, _, _, cx| view.show_turn(turn, cx)))
        });
        div()
            .w(px(MADE))
            .flex_none()
            .h_full()
            .border_l_1()
            .border_color(rgb(palette.line))
            .child(
                div()
                    .id("converse-made")
                    .size_full()
                    .overflow_y_scroll()
                    .p(px(S3))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .px(px(S2))
                            .pb(px(S1))
                            .semibold()
                            .child("Made in this conversation"),
                    )
                    .when(none, |d| {
                        d.child(
                            div()
                                .px(px(S2))
                                .small()
                                .text_color(rgb(palette.muted))
                                .child("Its charts and queries, as they come."),
                        )
                    })
                    .children(rows),
            )
    }
}

/// What the turns made, in order: an answer's rows or query, and any SQL
/// an answer in words holds.
fn made(turns: &[Turn]) -> Vec<Made> {
    turns
        .iter()
        .enumerate()
        .flat_map(|(at, turn)| {
            let told = turn.told.as_ref().filter(|told| told.undone.is_none());
            let told = told.map(|told| Made {
                turn: at,
                mark: Icon::Check,
                name: title_of(None, &turn.question),
                said: told.about().map_or_else(
                    || "Kept for the database".to_owned(),
                    |name| format!("Kept for {name}"),
                ),
            });
            told.into_iter()
                .chain(answer_made(at, turn, asked(turns, at)))
        })
        .collect()
}

/// Where an answer is kept: "Saved in Returns, and on Returns".
fn saved_said(asking: &Asking) -> String {
    let Some((_, folder)) = &asking.kept else {
        return "Not saved yet".to_owned();
    };
    let folder = if folder.is_empty() {
        "Questions"
    } else {
        folder
    };
    match &asking.board {
        Some((_, board)) => format!("Saved, and on {board}"),
        None => format!("Saved in {folder}"),
    }
}

/// What the answer of `turn`, the one at `at`, to `question` made.
fn answer_made(at: usize, turn: &Turn, question: &str) -> Option<Made> {
    if let Some(described) = &turn.described {
        let said = match described.ended.as_ref()? {
            Ended::Database(done) => units::count(
                u64::try_from(done.tables).unwrap_or(u64::MAX),
                "table",
                "tables",
            ),
            Ended::Table { said, columns, .. } => format!("{said} of {columns} columns"),
        };
        return Some(Made {
            turn: at,
            mark: Icon::Sparkle,
            name: format!("{}, described", described.name),
            said,
        });
    }
    if let Some(asking) = &turn.ask {
        let said = match (&asking.ran, &asking.sql) {
            (Some(_), _) => saved_said(asking),
            (None, Some(_)) if asking.phase == Phase::Ready => "Waiting for you".to_owned(),
            (None, Some(_)) => "Not run".to_owned(),
            (None, None) => return None,
        };
        return Some(Made {
            turn: at,
            mark: mark_of(asking.ran.as_ref()),
            name: title_of(asking.ran.as_ref(), question),
            said,
        });
    }
    sequelizer_context::parts(&turn.answer)
        .iter()
        .any(|part| matches!(part, Part::Sql(_)))
        .then(|| Made {
            turn: at,
            mark: Icon::Code,
            name: title_of(None, question),
            said: "SQL".to_owned(),
        })
}

/// A column no wider than `most`, with its margins.
fn column(most: f32) -> Div {
    div().w_full().max_w(px(most)).px(px(S6))
}

fn centred(column: Div) -> Div {
    div().w_full().flex().justify_center().child(column)
}

impl Focusable for ConverseView {
    fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        self.assistant.read(cx).focus_handle(cx)
    }
}

impl Render for ConverseView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        // The panel is hidden while this is shown: the arriving words are
        // drawn from here.
        if self.assistant.update(cx, |assistant, _| assistant.reveal()) {
            window.request_animation_frame();
        }
        let assistant = self.assistant.read(cx);
        let first = assistant.turns.first().map(|turn| turn.id);
        let rows = assistant.turns.len();
        let newest = assistant.turns.last().map(|turn| turn.id);
        if first == self.first {
            super::sync_rows(&self.list, rows, (newest, &mut self.newest));
        } else {
            self.first = first;
            self.newest = newest;
            self.list.reset(rows);
            self.list.set_follow_mode(FollowMode::Tail);
            self.following = true;
        }
        let page = if rows == 0 {
            self.beginning(window, cx)
        } else {
            let composer = self.composer(window, cx);
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .relative()
                        .child(self.conversation(cx))
                        .when(!self.following, |d| d.child(Self::jump(cx))),
                )
                .child(centred(column(READING).pt(px(S2)).pb(px(S4)).child(composer)).flex_none())
                .into_any_element()
        };
        self.dev_controls(window, cx);
        if std::mem::take(&mut self.refocus) {
            self.focus_handle(cx).focus(window, cx);
        }
        let open = self.controls.read(cx).is_open();
        let wide = window.viewport_size().width >= px(MADE_FROM);
        let dialog = self
            .controls
            .read(cx)
            .is_dialog()
            // Entity handles are cheap references.
            .then(|| self.controls.clone());
        div()
            .relative()
            .size_full()
            .flex()
            .bg(rgb(palette.work))
            .text_color(rgb(palette.work_text))
            .body()
            .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, _, cx| {
                let keys = &event.keystroke;
                if keys.key == "enter"
                    && keys.modifiers.platform
                    && super::ask::ready(view.assistant.read(cx))
                {
                    view.assistant.update(cx, Assistant::run_asked);
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .w(px(LIST))
                    .flex_none()
                    .h_full()
                    .bg(rgb(palette.tree))
                    .border_r_1()
                    .border_color(rgb(palette.border))
                    // Entity handles are cheap references.
                    .child(self.conversations.clone()),
            )
            .child(div().flex_1().min_w_0().h_full().child(page))
            .when(wide && rows > 0, |d| d.child(self.made(palette, cx)))
            // Under the open panel, so a press beside it only closes it.
            .when(open, |d| {
                d.child(div().id("controls-behind").absolute().inset_0().occlude())
            })
            .children(dialog)
    }
}
