//! Converse: conversations about the database as a page of their own (the
//! Converse boards). The conversations are listed beside the rail; the one
//! shown runs down a centred column, its answers live previews with their
//! own ways on; what it made is listed at the right. Before the first
//! question it is that question, large, or who answers when no model does.
//!
//! It draws the panel's own `Assistant`: asking here asks there. A table,
//! a saved question or a dashboard's tile is added to a question by name
//! (`converse/add.rs`), and only those go with it: what is open in Work
//! isn't looked at from here. `converse/start.rs` is the four cards a new
//! conversation begins from.

mod add;
mod find;
mod start;

use gpui::{
    AnyElement, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, FollowMode,
    IntoElement, KeyBinding, ListAlignment, ListOffset, ListState, ParentElement, Render,
    SharedString, Stateful, Styled, Subscription, Task, Window, actions, anchored, deferred, div,
    prelude::*, px, rgb,
};
use sequelizer_context::Part;

use super::ask::view::{asked, card_name, mark_of, title_of};
use super::ask::{Asking, Phase};
use sequelizer_engine::AiAccess;
use sequelizer_store::Whose;

use self::add::Finding;
use super::controls::{Controls, ControlsEvent};
use super::describe::Ended;
use super::steps::strip;
use super::view::{composer_frame, turn_view};
use super::{Assistant, Chip, Turn};
use crate::assets::Icon;
use crate::settings::Page;
use crate::shell::conversations::ConversationList;
use crate::shell::dashboards::Dashboards;
use crate::shell::questions::Questions;
use crate::theme::size::{HAIR, ICON, ICON_SMALL, LIST, RADIUS, S1, S2, S3, S4, S6, TIGHT};
use crate::theme::ty::Type;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, icon, tip};
use crate::units;

/// What the conversation made, at the right, in a window wide enough.
const MADE: f32 = 240.;
const MADE_FROM: f32 = 1_120.;
/// The conversation's column: centred, wide enough for a chart and a
/// query, narrow enough that a line of prose reads in one sweep.
const READING: f32 = 760.;
/// The column a new conversation starts in.
const STARTING: f32 = 698.;
/// Tables a question may take with it: more says nothing the catalog
/// doesn't.
const ATTACHED: usize = 6;

pub enum ConverseEvent {
    /// The tables added to the question changed.
    Attached,
    /// What Monitor sees now belongs in the question box.
    Slow,
    /// What the AI may do on this saved connection, as it is kept now.
    Access(AiAccess),
}

actions!(
    converse,
    [
        EarlierQuestion,
        LaterQuestion,
        AskOnTheSide,
        FindInConversation
    ]
);

const CONTEXT: &str = "Converse";

pub fn bind_keys(cx: &mut gpui::App) {
    cx.bind_keys([
        KeyBinding::new("alt-up", EarlierQuestion, Some(CONTEXT)),
        KeyBinding::new("alt-down", LaterQuestion, Some(CONTEXT)),
        KeyBinding::new("ctrl-enter", AskOnTheSide, Some(CONTEXT)),
        KeyBinding::new("cmd-f", FindInConversation, Some(CONTEXT)),
    ]);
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
    finding: Option<Finding>,
    /// What is looked for in the conversation shown.
    looking: Option<find::Looking>,
    /// A saved question being read, to be what the next is about.
    adding: Option<Task<()>>,
    /// Where questions and tiles are found.
    questions: Entity<Questions>,
    dashboards: Entity<Dashboards>,
    /// The turn picked under Made; none is the newest there.
    made_at: Option<usize>,
    /// The model, what it may do here, and who answers.
    controls: Entity<Controls>,
    /// The controls closed: typing goes back to the question box when
    /// next drawn.
    refocus: bool,
    /// The page's own, while the question box isn't drawn (who answers is
    /// chosen first): the window's keys work from there too.
    root: FocusHandle,
    /// `SEQUELIZER_DEV_CONTROLS`, until it is opened.
    dev_controls: Option<String>,
    /// `SEQUELIZER_DEV_ADD`, the same.
    dev_add: Option<String>,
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
    pub(in crate::shell) fn new(
        assistant: Entity<Assistant>,
        conversations: Entity<ConversationList>,
        (questions, dashboards): (Entity<Questions>, Entity<Dashboards>),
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
            finding: None,
            looking: None,
            adding: None,
            questions,
            dashboards,
            made_at: None,
            controls,
            refocus: false,
            root: cx.focus_handle(),
            dev_controls: std::env::var("SEQUELIZER_DEV_CONTROLS").ok(),
            dev_add: std::env::var("SEQUELIZER_DEV_ADD").ok(),
            _controls: changes,
            _assistant: observed,
        }
    }

    /// Puts right what stopped an answer: the model, or who answers.
    pub fn settle(&self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        // The controls' own copy.
        let place = self.assistant.read(cx).place.clone();
        self.controls.update(cx, |controls, cx| match page {
            Page::Pick => controls.models(place.as_ref(), window, cx),
            Page::Connection(_) => controls.toggle(place.as_ref(), cx),
            // Who answers is set up in Settings alone.
            _ => crate::windows::show_settings(page, cx),
        });
    }

    #[cfg(all(test, feature = "server-tests"))]
    pub const fn controls(&self) -> &Entity<Controls> {
        &self.controls
    }

    /// `SEQUELIZER_DEV_CONTROLS=panel|models|reads|rows`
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

    /// What goes with every question asked here: the tables added.
    pub fn tray(&self) -> Vec<Chip> {
        self.attached
            .iter()
            .map(|table| Chip {
                label: "Table",
                // The assistant's own copy.
                text: table.clone(),
                sql: false,
            })
            .collect()
    }

    /// No table goes with the next question: a conversation was left.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.finding = None;
        self.adding = None;
        self.made_at = None;
        if !self.attached.is_empty() {
            self.attached.clear();
            cx.emit(ConverseEvent::Attached);
        }
        cx.notify();
    }

    fn detach(&mut self, table: &str, cx: &mut Context<Self>) {
        self.attached.retain(|t| **t != *table);
        cx.emit(ConverseEvent::Attached);
        cx.notify();
    }

    /// Back to the newest words, following them again.
    fn follow(&mut self, cx: &mut Context<Self>) {
        self.list.set_follow_mode(FollowMode::Tail);
        self.following = true;
        self.made_at = None;
        cx.notify();
    }

    /// Turn `turn` at the top of the page.
    fn show_turn(&mut self, turn: usize, cx: &mut Context<Self>) {
        self.list.set_follow_mode(FollowMode::Normal);
        self.following = false;
        self.made_at = Some(turn);
        self.list.scroll_to(ListOffset {
            item_ix: turn,
            offset_in_item: px(0.),
        });
        cx.notify();
    }

    /// The question before the one at the top, or the one after; past the
    /// last, the newest words are followed again.
    fn step(&mut self, later: bool, cx: &mut Context<Self>) {
        // The last ones may fit under one another: none of them is ever at
        // the top, and the end is where they are.
        if later && self.list.is_scrolled_to_end() == Some(true) {
            self.follow(cx);
            return;
        }
        let turns = self.assistant.read(cx).turns.len();
        let top = self.list.logical_scroll_top();
        let within = top.offset_in_item > px(1.);
        match question_from((top.item_ix, within), later, turns) {
            Some(turn) => self.show_turn(turn, cx),
            None if later => self.follow(cx),
            None => {}
        }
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
                let row = assistant
                    .turns
                    .get(index)
                    .map(|turn| turn_view(assistant, &this, index, turn, palette, true, runnable));
                let found = view.is_found(index);
                column(READING)
                    // Its place in the margin is where it was found.
                    .when(found, |d| d.relative().child(find::found_mark(palette)))
                    .pt(px(if index == 0 { S4 } else { 0. }))
                    .pb(px(if index == last { S4 } else { 32. }))
                    .children(row)
                    .map(centred)
                    .into_any_element()
            }),
        )
        .size_full()
    }

    /// Over a conversation opened from the list: when it was, that its
    /// answers are from then, and the way to read them all again.
    fn began(&self, cx: &Context<Self>) -> Option<Div> {
        let palette = theme::palette(cx);
        let assistant = self.assistant.read(cx);
        assistant.turns.first().filter(|turn| turn.earlier)?;
        let day = self.conversations.read(cx).began(assistant.thread()?)?;
        let day = match &*day {
            "Today" => "earlier today",
            "Yesterday" => "yesterday",
            other => other,
        };
        let unread = assistant.unread();
        let read = assistant.turns.iter().any(|turn| {
            let asking = turn.ask.as_ref();
            turn.earlier && asking.is_some_and(|asking| asking.ran.is_some())
        });
        let as_then = if read {
            "The words are as they were then, the rows from now."
        } else {
            "The answers are as they were then."
        };
        let label = if unread == 1 {
            "Refresh".to_owned()
        } else {
            format!("Refresh all {unread}")
        };
        Some(
            strip(
                Icon::History,
                format!("From {day}. {as_then}").into(),
                palette,
            )
            .when(unread > 0, |d| {
                d.child(
                    Button::new("converse-again", label)
                        .icon(Icon::Retry)
                        .disabled(assistant.is_reading_again())
                        .render(palette)
                        .debug_selector(|| "converse-again".to_owned())
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.assistant
                                .update(cx, |assistant, cx| assistant.read_again(None, cx));
                        })),
                )
            }),
        )
    }

    /// The conversation over the question box, or what to begin from.
    fn page(&self, rows: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if rows == 0 {
            return self.beginning(window, cx);
        }
        let composer = self.composer(window, cx);
        // Over the list, not in it: a long conversation opens at its end.
        let began = self.began(cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(
                began.map(|began| centred(column(READING).py(px(S3)).child(began)).flex_none()),
            )
            .children(self.looking_bar(cx))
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
    }

    /// The tables that go with what is asked, each taken off when pressed.
    fn attached_tables(&self, palette: &Palette, cx: &Context<Self>) -> Vec<Stateful<Div>> {
        let dialect = self.assistant.read(cx).dialect();
        let chips = self.attached.iter().map(|table| {
            let gone = table.clone();
            attached(
                Icon::Table,
                palette.kinds.table,
                dialect.said(table).to_owned(),
                palette,
            )
            .on_click(cx.listener(move |view, _, _, cx| view.detach(&gone, cx)))
        });
        chips.collect()
    }

    /// The question box, and what goes with it.
    fn composer(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let palette = theme::palette(cx);
        let above = self
            .assistant
            .update(cx, |assistant, cx| assistant.over_composer(palette, cx));
        let tables = self.attached_tables(palette, cx);
        let assistant = self.assistant.read(cx);
        let about = assistant.about_next().map(|about| {
            let said = add::said(about).to_string();
            attached(about.mark(), palette.muted, said, palette).on_click(cx.listener(
                |view, _, _, cx| {
                    view.assistant
                        .update(cx, |assistant, cx| assistant.set_about(None, cx));
                },
            ))
        });
        let made_for = assistant.made_for().map(|(_, name)| {
            let said = format!("For {name}");
            attached(Icon::Overview, palette.muted, said, palette).on_click(cx.listener(
                |view, _, _, cx| {
                    view.assistant
                        .update(cx, |assistant, cx| assistant.set_made_for(None, cx));
                },
            ))
        });
        let any = !self.attached.is_empty() || about.is_some() || made_for.is_some();
        let chips = any.then(|| {
            div()
                .flex()
                .flex_wrap()
                .gap(px(S1))
                .children(made_for)
                .children(about)
                .children(tables)
        });
        let focused = assistant.focus_handle(cx).is_focused(window);
        let add = div()
            .relative()
            .child(
                Button::new("converse-add", "Add a table, question or tile")
                    .kind(Kind::Quiet)
                    .icon(Icon::At)
                    .small()
                    .render(palette)
                    .debug_selector(|| "converse-add".to_owned())
                    .on_click(cx.listener(|view, _, window, cx| view.find("", window, cx))),
            )
            .children(self.finder(palette, cx));
        let foot = div()
            .relative()
            .flex()
            .items_center()
            .gap(px(S2))
            .pl(px(S1))
            .pr(px(TIGHT))
            .pb(px(TIGHT))
            .child(add)
            .child(div().flex_1())
            .children(
                assistant
                    .spent()
                    .map(|spent| spent.mr(px(S1)).caption().text_color(rgb(palette.muted))),
            )
            // Neither is known before the window is connected.
            .when(assistant.place.is_some(), |foot| {
                foot.child(
                    assistant
                        .reach(palette)
                        .on_click(cx.listener(|view, _, _, cx| view.control(cx))),
                )
                .child(
                    assistant
                        .model_button(palette)
                        .on_click(cx.listener(|view, _, _, cx| view.control(cx))),
                )
            })
            .child(self.panel(cx));
        // An entity handle is a cheap reference.
        let input = assistant.composer.clone();
        let asks = if assistant.turns.is_empty() {
            "Ask in your own words, or type SQL"
        } else {
            "Ask a follow-up, or type SQL"
        };
        input.update(cx, |field, cx| field.set_placeholder(asks, cx));
        let (aside, send) = self.assistant.update(cx, |assistant, cx| {
            (
                assistant.aside_button(palette, cx),
                assistant.send(palette, cx),
            )
        });
        div().flex().flex_col().gap(px(TIGHT)).child(above).child(
            composer_frame(focused, palette)
                .children(chips.map(|chips| chips.px(px(S3)).pt(px(S2))))
                .child(div().px(px(S3)).pt(px(S2)).pb(px(S1)).child(input))
                .child(foot.children(aside).child(send)),
        )
    }

    /// The controls, over the buttons that open them.
    fn panel(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let below = self.opens_below(cx);
        let hung = div().absolute().right_0();
        let (hung, anchor) = if below {
            (hung.top_full(), gpui::Anchor::TopRight)
        } else {
            (hung.top_0(), gpui::Anchor::BottomRight)
        };
        hung.child(deferred(
            anchored()
                .anchor(anchor)
                .snap_to_window()
                // Entity handles are cheap references.
                .child(div().py(px(S1)).child(self.controls.clone())),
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
        if let Some(unset) = assistant.unset() {
            return page(
                column(STARTING)
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(S4))
                    .child(div().greeting().child("Talk to your database"))
                    .child(div().text_color(rgb(palette.muted)).child(unset.said()))
                    .child(unset.button(Kind::Primary, palette)),
            );
        }
        let connected = assistant.place.is_some();
        let title = assistant.place.as_ref().map_or_else(
            || "Connect to ask about this database.".to_owned(),
            |place| format!("What do you want to know about {}?", place.database),
        );
        page(
            column(STARTING)
                .flex()
                .flex_col()
                .gap(px(S4))
                .child(div().greeting().child(title))
                .child(self.composer(window, cx))
                // What they ask about is read once it is connected.
                .when(connected, |page| page.child(self.starting(palette, cx))),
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
                    .debug_selector(|| "converse-jump".to_owned())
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
        let made = made(self.assistant.read(cx));
        let none = made.is_empty();
        let hover = palette.hover;
        let on = self.made_at.or_else(|| made.last().map(|one| one.turn));
        // The newest first: it is the one being talked about.
        let rows = made.into_iter().enumerate().rev().map(|(at, one)| {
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
                .when(on == Some(turn), |d| d.bg(rgb(palette.code.menu_selected)))
                .when(on != Some(turn), |d| d.hover(move |s| s.bg(rgb(hover))))
                .child(div().pt(px(1.)).child(icon(one.mark, ICON, palette.muted)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().line_clamp(2).child(one.name))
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
                    .gap(px(HAIR))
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
fn made(assistant: &Assistant) -> Vec<Made> {
    let turns = &assistant.turns;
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
            told.into_iter().chain(answer_made(assistant, at, turn))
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

/// Where an answer's query stands among those changed from one another:
/// "Your version", "First version".
fn version_said(turns: &[Turn], at: usize) -> Option<&'static str> {
    let changed = |turn: &Turn| {
        let own = turn.own.as_ref();
        own.is_some_and(|own| own.whose == Whose::Changed)
    };
    if changed(turns.get(at)?) {
        return Some("Your version");
    }
    turns
        .get(at + 1)
        .is_some_and(changed)
        .then_some("First version")
}

/// What the answer of `turn`, the one at `at`, made.
fn answer_made(assistant: &Assistant, at: usize, turn: &Turn) -> Option<Made> {
    let turns = &assistant.turns;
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
            _ if asking.kept.is_some() => saved_said(asking),
            _ if asking.was_ms.is_some() => "Rewritten, same rows".to_owned(),
            (Some(_), _) => {
                version_said(turns, at).map_or_else(|| saved_said(asking), str::to_owned)
            }
            (None, Some(_)) if asking.read_at.is_some() => saved_said(asking),
            (None, Some(_)) if asking.phase == Phase::Ready => "Waiting for you".to_owned(),
            (None, Some(_)) => "Not run".to_owned(),
            (None, None) => return None,
        };
        return Some(Made {
            turn: at,
            mark: mark_of(asking.ran.as_ref()),
            name: card_name(turns, at),
            said,
        });
    }
    let sql = sequelizer_context::parts(&turn.answer)
        .iter()
        .any(|part| matches!(part, Part::Sql(_)));
    if sql {
        return Some(Made {
            turn: at,
            mark: Icon::Code,
            name: title_of(None, asked(turns, at)),
            said: "SQL".to_owned(),
        });
    }
    assistant.points_at(turn).map(|table| Made {
        turn: at,
        mark: Icon::Table,
        name: assistant.name_of(table),
        said: "A table".to_owned(),
    })
}

/// A column no wider than `most`, with its margins.
fn column(most: f32) -> Div {
    div().w_full().max_w(px(most)).px(px(S6))
}

/// The question to go to from the one at the top, `within` it where its
/// beginning is above the page.
fn question_from((top, within): (usize, bool), later: bool, turns: usize) -> Option<usize> {
    if later {
        Some(top + 1).filter(|next| *next < turns)
    } else if within {
        Some(top)
    } else {
        top.checked_sub(1)
    }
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
            self.look_again(window, cx);
        }
        let page = self.page(rows, window, cx);
        self.dev_controls(window, cx);
        self.dev_add(window, cx);
        if std::mem::take(&mut self.refocus) {
            self.focus_handle(cx).focus(window, cx);
        }
        // Whichever of the two is drawn has the keyboard.
        let asking = self.focus_handle(cx);
        let choosing = rows == 0 && self.assistant.read(cx).unset().is_some();
        if choosing && asking.is_focused(window) {
            self.root.focus(window, cx);
        } else if !choosing && self.root.is_focused(window) {
            asking.focus(window, cx);
        }
        let open = self.controls.read(cx).is_open();
        let wide = window.viewport_size().width >= px(MADE_FROM);
        div()
            .key_context(CONTEXT)
            .on_action(cx.listener(|view, _: &EarlierQuestion, _, cx| view.step(false, cx)))
            .on_action(cx.listener(|view, _: &LaterQuestion, _, cx| view.step(true, cx)))
            .on_action(cx.listener(|view, _: &AskOnTheSide, _, cx| {
                view.assistant.update(cx, Assistant::submit_aside);
            }))
            .on_action(cx.listener(|view, _: &FindInConversation, window, cx| {
                view.look("", window, cx);
            }))
            .track_focus(&self.root)
            .relative()
            .size_full()
            .flex()
            // Before the first question the box and the cards stand on it.
            .bg(rgb(if rows == 0 {
                palette.page
            } else {
                palette.work
            }))
            .text_color(rgb(palette.work_text))
            .body()
            .capture_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && view.stop_looking(cx) {
                    cx.stop_propagation();
                    return;
                }
                view.assistant.update(cx, |a, cx| a.esc_offers(event, cx));
            }))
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
    }
}

#[cfg(test)]
mod tests {
    use super::question_from;

    #[test]
    fn questions_are_gone_through_one_at_a_time() {
        // From the end of a long answer, first to its own question.
        assert_eq!(question_from((2, true), false, 3), Some(2));
        assert_eq!(question_from((2, false), false, 3), Some(1));
        assert_eq!(question_from((0, false), false, 3), None);
        assert_eq!(question_from((1, true), true, 3), Some(2));
        assert_eq!(question_from((2, false), true, 3), None);
        assert_eq!(question_from((0, false), true, 0), None);
    }
}
