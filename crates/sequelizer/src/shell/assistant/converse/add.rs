//! What goes with a question, found by name over the question box: this
//! database's tables, its saved questions and its dashboards' tiles, in one
//! flat list. A table stays with the conversation until it is taken off; a
//! question or a tile is what the next question is about, one at a time.

use gpui::{
    Context, Entity, Focusable as _, IntoElement, SharedString, Stateful, Subscription, Window,
    anchored, deferred, div, prelude::*, px, rgb,
};

use super::super::about::{About, OnBoard, Origin};
use super::{ATTACHED, ConverseView};
use crate::assets::Icon;
use crate::field::{FieldEvent, TextField};
use crate::shell::flat::{list_heading, list_row};
use crate::theme::Palette;
use crate::theme::size::{ICON, S1, S2};
use crate::theme::ty::Type as _;
use crate::ui::{icon, menu_panel, menu_rule};

/// The panel's width.
const WIDTH: f32 = 324.;
/// How many of each kind are listed: typing finds the rest.
const TABLES: usize = 5;
const OTHERS: usize = 3;

/// Something to add.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Found {
    /// `schema.table`.
    Table(Box<str>),
    Question(i64, SharedString),
    Tile {
        board: i64,
        tile: u32,
        /// "Reasons for a refund, on Returns".
        said: SharedString,
    },
}

impl Found {
    const fn group(&self) -> &'static str {
        match self {
            Self::Table(_) => "Tables",
            Self::Question(..) => "Questions",
            Self::Tile { .. } => "Tiles",
        }
    }
}

/// Looking for something to add.
pub(super) struct Finding {
    field: Entity<TextField>,
    /// The line ↵ adds.
    at: usize,
    _events: Subscription,
}

impl ConverseView {
    /// Opens the panel with `typed` in it, or closes it.
    pub(super) fn find(&mut self, typed: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.finding.take().is_some() {
            self.focus_box(window, cx);
            return;
        }
        let database = self.assistant.read(cx).place.as_ref();
        let hint = database.map_or_else(
            || "Find anything here".to_owned(),
            |place| format!("Find anything on {}", place.database),
        );
        let field = cx.new(|cx| {
            TextField::new(typed, cx)
                .with_icon(Icon::Search)
                .with_placeholder(hint)
                .frameless()
        });
        let events = cx.subscribe_in(&field, window, |view, _, event, window, cx| match event {
            FieldEvent::Changed => {
                if let Some(finding) = &mut view.finding {
                    finding.at = 0;
                }
                cx.notify();
            }
            FieldEvent::Submit => {
                let at = view.finding.as_ref().map_or(0, |finding| finding.at);
                if let Some(found) = view.found(cx).into_iter().nth(at) {
                    view.add(&found, window, cx);
                }
            }
        });
        field.read(cx).focus_handle(cx).focus(window, cx);
        self.finding = Some(Finding {
            field,
            at: 0,
            _events: events,
        });
        cx.notify();
    }

    /// What is there by the name being typed, those not added yet.
    pub(super) fn found(&self, cx: &Context<Self>) -> Vec<Found> {
        let Some(finding) = &self.finding else {
            return Vec::new();
        };
        let typed = finding.field.read(cx).text().trim().to_lowercase();
        let holds = |name: &str| name.to_lowercase().contains(&typed);
        let assistant = self.assistant.read(cx);
        let tables = assistant
            .catalog
            .readable()
            .map(|table| format!("{}.{}", table.name.schema, table.name.table))
            .filter(|name| holds(name) && !assistant.attached.iter().any(|t| **t == **name))
            .take(TABLES)
            .map(|name| Found::Table(name.into()));
        let questions = self.questions.read(cx).all().iter();
        let questions = questions
            .filter(|question| holds(&question.name))
            .take(OTHERS)
            .map(|question| Found::Question(question.id, question.name.to_string().into()));
        let tiles = self.dashboards.read(cx).tiles(cx);
        let tiles = tiles
            .map(|(dashboard, tile, name)| Found::Tile {
                board: dashboard.id,
                tile,
                said: format!("{name}, on {}", dashboard.board.name).into(),
            })
            .filter(|tile| matches!(tile, Found::Tile { said, .. } if holds(said)))
            .take(OTHERS);
        tables.chain(questions).chain(tiles).collect()
    }

    pub(super) fn add(&mut self, found: &Found, window: &mut Window, cx: &mut Context<Self>) {
        match found {
            Found::Table(table) => self.attach(table, window, cx),
            Found::Question(id, _) => self.go_on_from(*id, window, cx),
            Found::Tile { board, tile, .. } => {
                let about = self.dashboards.read(cx).about(*board, *tile, cx);
                self.about(about, cx);
                self.focus_box(window, cx);
            }
        }
    }

    /// The next question is about saved question `id`, once it is read.
    pub(super) fn go_on_from(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(reading) = self.questions.read(cx).about(id, cx) {
            self.adding = Some(cx.spawn(async move |view, cx| {
                let about = reading.await;
                view.update(cx, |view, cx| view.about(about, cx))
                    // The window closed meanwhile.
                    .ok();
            }));
        }
        self.focus_box(window, cx);
    }

    fn about(&self, about: Option<About>, cx: &mut Context<Self>) {
        if about.is_some() {
            self.assistant
                .update(cx, |assistant, cx| assistant.set_about(about, cx));
        }
    }

    /// The panel put away, typing goes to the question box.
    fn focus_box(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finding = None;
        self.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// Adds a table to the question being written.
    pub(in crate::shell) fn attach(
        &mut self,
        table: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.assistant.update(cx, |assistant, _| {
            let attached = &mut assistant.attached;
            if attached.len() < ATTACHED && !attached.iter().any(|t| **t == *table) {
                attached.push(table.into());
            }
        });
        self.focus_box(window, cx);
    }

    /// `SEQUELIZER_DEV_ADD=<words>[!<question>]` looks for those words
    /// once there is something by them; `!` adds the first, and then asks
    /// the question, if any. For development, never in normal use.
    pub(super) fn dev_add(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(what) = self.dev_add.take() else {
            return;
        };
        cx.defer_in(window, move |view, window, cx| {
            let (words, asked) = match what.split_once('!') {
                Some((words, asked)) => (words, Some(asked)),
                None => (what.as_str(), None),
            };
            view.find(words, window, cx);
            let found = view.found(cx).into_iter().next();
            let (Some(first), true) = (found, view.assistant.read(cx).rules.is_some()) else {
                // Not read yet: looked for again when next drawn.
                view.finding = None;
                view.dev_add = Some(what);
                return;
            };
            if let Some(asked) = asked {
                view.add(&first, window, cx);
                if !asked.is_empty() {
                    // A question's SQL is read first, as it is long before
                    // anyone has typed.
                    let (adding, asked) = (view.adding.take(), asked.to_owned());
                    view.adding = Some(cx.spawn(async move |view, cx| {
                        if let Some(adding) = adding {
                            adding.await;
                        }
                        view.update(cx, |view, cx| {
                            view.assistant
                                .update(cx, |assistant, cx| assistant.ask(&asked, cx));
                        })
                        // The window closed meanwhile.
                        .ok();
                    }));
                }
            }
        });
    }

    fn finding_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let last = self.found(cx).len().saturating_sub(1);
        let Some(finding) = &mut self.finding else {
            return;
        };
        match event.keystroke.key.as_str() {
            "escape" => self.focus_box(window, cx),
            "down" => finding.at = (finding.at + 1).min(last),
            "up" => finding.at = finding.at.saturating_sub(1),
            _ => return,
        }
        cx.notify();
        cx.stop_propagation();
    }

    /// The panel, over the button that asked.
    pub(super) fn finder(
        &self,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let finding = self.finding.as_ref()?;
        let found = self.found(cx);
        let none = found.is_empty();
        let dialect = self.assistant.read(cx).dialect();
        let mut group = "";
        let rows = found.into_iter().enumerate().flat_map(|(at, one)| {
            let heading = (one.group() != group).then(|| list_heading(one.group(), palette));
            group = one.group();
            let row = row(at, &one, at == finding.at, dialect, palette)
                .on_click(cx.listener(move |view, _, window, cx| view.add(&one, window, cx)));
            heading
                .map(IntoElement::into_any_element)
                .into_iter()
                .chain([row.into_any_element()])
        });
        // Entity handles are cheap references.
        let field = finding.field.clone();
        let below = self.opens_below(cx);
        let anchor = if below {
            gpui::Anchor::TopLeft
        } else {
            gpui::Anchor::BottomLeft
        };
        let hung = div().absolute().left_0();
        let hung = if below { hung.top_full() } else { hung.top_0() };
        Some(
            hung.child(deferred(
                anchored().anchor(anchor).snap_to_window().child(
                    menu_panel(palette)
                        .occlude()
                        .w(px(WIDTH))
                        .my(px(S1))
                        .on_mouse_down_out(cx.listener(|view, _, _, cx| {
                            view.finding = None;
                            cx.notify();
                        }))
                        .capture_key_down(cx.listener(Self::finding_key))
                        .child(field)
                        .child(menu_rule(palette))
                        .children(rows)
                        .when(none, |d| {
                            d.child(
                                div()
                                    .p(px(S2))
                                    .small()
                                    .text_color(rgb(palette.muted))
                                    .child("Nothing here has that in its name."),
                            )
                        }),
                ),
            )),
        )
    }

    /// Whether what the question box opens hangs under it: before the
    /// first question the box is mid-page, its heading over it.
    pub(super) fn opens_below(&self, cx: &gpui::App) -> bool {
        self.assistant.read(cx).turns.is_empty()
    }
}

fn row(
    at: usize,
    found: &Found,
    on: bool,
    dialect: sequelizer_sql::Dialect,
    palette: &Palette,
) -> Stateful<gpui::Div> {
    let (mark, ink, name) = match found {
        Found::Table(name) => (
            Icon::Table,
            palette.kinds.table,
            SharedString::from(dialect.said(name).to_owned()),
        ),
        // Cheap shared strings.
        Found::Question(_, name) => (Icon::Question, palette.muted, name.clone()),
        Found::Tile { said, .. } => (Icon::Overview, palette.muted, said.clone()),
    };
    let hover = palette.hover;
    list_row(palette)
        .id(("converse-found", at))
        .debug_selector(move || format!("converse-found-{at}"))
        .cursor_pointer()
        .when(on, |d| d.bg(rgb(palette.chip)))
        .hover(move |s| s.bg(rgb(hover)))
        .child(icon(mark, ICON, ink))
        .child(div().flex_1().min_w_0().truncate().child(name))
}

/// What a chip over the question box says of what it is about.
pub(super) fn said(about: &About) -> SharedString {
    match &about.from {
        Origin::Tile(OnBoard { on, .. }) => format!("{}, on {on}", about.name).into(),
        // A cheap shared string.
        Origin::Query(_) | Origin::Question(_) => about.name.clone(),
    }
}
