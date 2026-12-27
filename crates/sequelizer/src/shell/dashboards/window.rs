//! Dashboards in its window: the section's hold and what its events do.

use gpui::{Context, Entity, Focusable as _, Subscription, Window, div, prelude::*, px};
use sequelizer_engine::Surface;
use sequelizer_engine::chart::Look;
use sequelizer_engine::question::{Asks, CameFrom};
use sequelizer_store::NewQuestion;

use super::errand::MadeFor;
use super::put::{PutEvent, PutSheet};
use super::{Dashboards, DashboardsEvent};
use crate::shell::assistant::about::{OnBoard, Onto};
use crate::shell::finder::Finder;
use crate::shell::questions::{KeptFrom, QuestionsEvent};
use crate::shell::{Shell, came};
use crate::theme::Palette;

/// Where a question goes on the dashboards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::shell) enum Place {
    New,
    /// On this one: where it first fits, or by a tile that is there.
    On {
        board: i64,
        by: Option<(u32, Onto)>,
    },
    /// On the one it was made for, which is then shown.
    Back(MadeFor),
}

impl From<Option<i64>> for Place {
    /// None is a new one.
    fn from(on: Option<i64>) -> Self {
        on.map_or(Self::New, |board| Self::On { board, by: None })
    }
}

/// The section, kept while other sections are shown.
pub(in crate::shell) struct DashboardsHold {
    pub view: Entity<Dashboards>,
    /// "Add to a dashboard" for an answer, while open.
    sheet: Option<(Entity<PutSheet>, Subscription)>,
    /// The dashboard an answer was put on, and the way back to it.
    came: Option<(i64, came::CameFrom)>,
    _events: Subscription,
}

impl DashboardsHold {
    pub(in crate::shell) fn new(
        questions: &crate::shell::questions::window::QuestionsHold,
        finder: &Entity<Finder>,
        window: &Window,
        cx: &mut Context<Shell>,
    ) -> Self {
        // Entity handles are cheap references.
        let (view, reader) = (questions.view.clone(), questions.reader());
        let view = cx.new(|cx| Dashboards::new(view, reader, cx));
        let events = cx.subscribe_in(&view, window, Shell::on_dashboards);
        finder.update(cx, |finder, _| finder.search_dashboards(&view));
        questions.view.update(cx, |questions, _| {
            questions.set_dashboards(view.downgrade());
        });
        Self {
            view,
            sheet: None,
            came: None,
            _events: events,
        }
    }
}

impl Shell {
    pub(in crate::shell) fn dashboards_shown(&self) -> bool {
        self.surface == Surface::Dashboards
    }

    /// Shows Dashboards, as it was left.
    pub(in crate::shell) fn open_dashboards(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.surface = Surface::Dashboards;
        self.dashboards.view.update(cx, Dashboards::read_new);
        self.dashboards
            .view
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
        cx.notify();
    }

    /// Shows dashboard `id`.
    pub(in crate::shell) fn show_dashboard(
        &mut self,
        id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_dashboards(window, cx);
        self.dashboards
            .view
            .update(cx, |view, cx| view.show(id, cx));
    }

    /// ⌃⇥ on a dashboard with pages goes to its next, or the one before.
    /// Returns whether it was one.
    pub(in crate::shell) fn step_dashboard(&self, later: bool, cx: &mut Context<Self>) -> bool {
        self.surface == Surface::Dashboards
            && self
                .dashboards
                .view
                .update(cx, |view, cx| view.step_tab(later, cx))
    }

    /// A new dashboard with question `question` on it.
    pub(in crate::shell) fn new_dashboard(
        &mut self,
        question: Option<i64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_dashboards(window, cx);
        self.dashboards
            .view
            .update(cx, |view, cx| view.start_new(question, window, cx));
    }

    fn on_dashboards(
        &mut self,
        _: &Entity<Dashboards>,
        event: &DashboardsEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            DashboardsEvent::OpenQuery { sql, title, took } => {
                self.new_tab(sql, window, cx);
                if let Some(tab) = self.tabs.last_mut() {
                    // A title is a cheap shared string.
                    tab.title = Some(title.clone());
                }
                self.run_arrived(*took, cx);
                cx.notify();
            }
            DashboardsEvent::Listed => {
                self.questions.view.update(cx, |_, cx| cx.notify());
                self.answers_on_dashboards(cx);
                let asked = self.assistant.read(cx).made_for().map(|(it, _)| *it);
                if let Some(made_for) = asked {
                    self.name_made_for(Some(made_for), cx);
                }
                if self.finding {
                    self.finder.update(cx, Finder::refresh);
                }
            }
            DashboardsEvent::Kept => {
                let own = window.window_handle().window_id();
                cx.defer(move |cx| crate::windows::dashboards_kept(own, cx));
            }
            DashboardsEvent::Write(made_for) => self.write_for(*made_for, window, cx),
            DashboardsEvent::AskFor(made_for) => self.ask_for(*made_for, window, cx),
            DashboardsEvent::NewOneIs(kept) => self.new_one_is(*kept, cx),
            DashboardsEvent::Ask(about) => {
                // The conversation's own: the menu may be pressed again.
                self.ask_about_this(about.as_deref().cloned(), window, cx);
            }
            DashboardsEvent::Look(looked) => {
                self.open_questions(window, cx);
                // The page's own copies: the event goes once all heard it.
                let (closer, board) = (looked.closer.clone(), looked.board.clone());
                let within = looked.within.clone();
                self.questions.view.update(cx, |view, cx| match within {
                    Some(within) => view.break_tile(closer, within, board, window, cx),
                    None => view.look_into(closer, Some(board), cx),
                });
            }
            DashboardsEvent::Question(id, edit) => {
                self.show_question(*id, window, cx);
                if *edit {
                    self.questions
                        .view
                        .update(cx, crate::shell::questions::Questions::edit_once_read);
                }
            }
        }
    }

    /// "Add to dashboard" on an answer: it is kept as a question on the
    /// way, unless it is one.
    pub(in crate::shell) fn put_answer(
        &mut self,
        turn: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let assistant = self.assistant.read(cx);
        let kept = assistant.question_of(turn);
        let Some((_, name, _)) = assistant.to_keep(turn) else {
            return;
        };
        if let Some((made_for, _)) = assistant.made_for() {
            let on = Place::Back(*made_for);
            match kept {
                Some(id) => self.put_question(id, &on, window, cx),
                None => self.keep_and_put(turn, &name, on, cx),
            }
            return;
        }
        let view = self.dashboards.view.read(cx);
        let on: Vec<i64> = kept.map_or_default(|id| view.with_question(id).map(|d| d.id).collect());
        // The sheet's own copy, while the list may be read again.
        let list = view.all().iter().map(|d| (d.clone(), on.contains(&d.id)));
        let list = list.collect();
        let name = kept.is_none().then_some(&*name);
        let sheet = cx.new(|cx| PutSheet::new(list, name, window, cx));
        let events = cx.subscribe_in(&sheet, window, move |shell, _, event, window, cx| {
            shell.dashboards.sheet = None;
            if let PutEvent::Put { name, on } = event {
                match kept {
                    Some(id) => shell.put_question(id, &(*on).into(), window, cx),
                    None => shell.keep_and_put(turn, name, (*on).into(), cx),
                }
            }
            if shell.converse_shown() {
                shell.open_converse(window, cx);
            }
            cx.notify();
        });
        self.dashboards.sheet = Some((sheet, events));
        cx.notify();
    }

    /// An answer that is on a dashboard says so, and leads there.
    fn answers_on_dashboards(&self, cx: &mut Context<Self>) {
        // An entity handle is a cheap reference.
        let view = self.dashboards.view.clone();
        self.assistant.update(cx, |assistant, cx| {
            let on: Vec<(i64, i64, gpui::SharedString)> = view
                .read(cx)
                .all()
                .iter()
                .flat_map(|d| {
                    let name = gpui::SharedString::from(d.board.name.to_string());
                    let questions = d.board.questions().into_iter();
                    // A shared string: a cheap reference.
                    questions.map(move |question| (question, d.id, name.clone()))
                })
                .collect();
            let find = |id| {
                let found = on.iter().find(|(question, ..)| *question == id);
                found.map(|(_, board, name)| (*board, name.clone())) // shared
            };
            assistant.dashboards_are(find, cx);
        });
    }

    /// An answer about a tile goes on that tile's dashboard, in its place
    /// or beside it, kept as a question on the way unless it is one.
    pub(in crate::shell) fn answer_on_tile(
        &mut self,
        turn: u64,
        onto: Onto,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let assistant = self.assistant.read(cx);
        let kept = assistant.question_of(turn);
        let (Some(tile), Some((_, name, _))) = (assistant.tile_of(turn), assistant.to_keep(turn))
        else {
            return;
        };
        let (board, by) = (tile.board, Some((tile.tile, onto)));
        // Deleted since: the person picks another.
        if !self
            .dashboards
            .view
            .read(cx)
            .all()
            .iter()
            .any(|d| d.id == board)
        {
            self.put_answer(turn, window, cx);
            return;
        }
        let place = Place::On { board, by };
        match kept {
            Some(id) => self.put_question(id, &place, window, cx),
            None => self.keep_and_put(turn, &name, place, cx),
        }
    }

    /// Keeps the answer as a question called `name`, then puts it there.
    fn keep_and_put(&self, turn: u64, name: &str, on: Place, cx: &mut Context<Self>) {
        let assistant = self.assistant.read(cx);
        let thread = assistant.thread();
        let Some((sql, _, chart)) = assistant.to_keep(turn) else {
            return;
        };
        let new = NewQuestion {
            name: name.into(),
            came: CameFrom::Conversation(thread),
            asks: Asks {
                sql: sql.trim().trim_end_matches(';').trim_end().into(),
                ..Asks::default()
            },
            look: Look::of(chart),
            ..NewQuestion::default()
        };
        self.questions.view.update(cx, |view, cx| {
            view.save_new(
                new,
                move |view, saved, cx| match saved {
                    Ok(id) => cx.emit(QuestionsEvent::Kept(
                        id,
                        "".into(),
                        KeptFrom::Put { turn, on },
                    )),
                    Err(reason) => view.trouble(reason),
                },
                cx,
            );
        });
    }

    /// Question `id` goes on a dashboard; a new one is then shown to be
    /// named and arranged.
    pub(in crate::shell) fn put_question(
        &mut self,
        id: i64,
        on: &Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match *on {
            Place::On { board, by } => self
                .dashboards
                .view
                .update(cx, |view, cx| view.put_on(board, id, by, cx)),
            Place::New => self.new_dashboard(Some(id), window, cx),
            Place::Back(made_for) => self.put_there(id, made_for, window, cx),
        }
    }

    /// The dashboard an answer is on, with the way back to the answer.
    pub(in crate::shell) fn dashboard_by_answer(
        &mut self,
        (id, question): (i64, i64),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let all = self.questions.view.read(cx).all();
        let name = all.iter().find(|q| q.id == question).map(|q| &*q.name);
        let here = name.map(|name| format!("{name} is on it now."));
        self.dashboards.came = self.came_from(here.as_deref(), cx).map(|came| (id, came));
        self.show_dashboard(id, window, cx);
    }

    /// The dashboard of a tile a conversation is about, the same.
    pub(in crate::shell) fn dashboard_of(
        &mut self,
        tile: &OnBoard,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dashboards.came = self.came_from(None, cx).map(|came| (tile.board, came));
        self.show_dashboard(tile.board, window, cx);
        self.dashboards
            .view
            .update(cx, |view, cx| view.show_tab_of(tile.tile, cx));
    }

    /// The bar over a dashboard an answer led to.
    pub(in crate::shell) fn dashboard_came_bar(
        &self,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<gpui::Div> {
        let (id, came) = self.dashboards.came.as_ref()?;
        if self.dashboards.view.read(cx).shown() != Some(*id) || !self.conversation_led_here() {
            return None;
        }
        self.way_back(came, palette, cx, Self::leave_dashboard)
    }

    /// Back to the conversation that led to the dashboard shown.
    pub(in crate::shell) fn leave_dashboard(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((_, came)) = self.dashboards.came.take() {
            self.back_to(&came, window, cx);
        }
    }

    /// The box over the page.
    pub(in crate::shell) fn put_sheet(&self, palette: &Palette) -> Option<gpui::Div> {
        self.dashboards.sheet.as_ref().map(|(sheet, _)| {
            div()
                .absolute()
                .inset_0()
                .pt(px(96.))
                .flex()
                .justify_center()
                .items_start()
                .bg(gpui::rgba(palette.shadow))
                .occlude()
                // An entity handle is a cheap reference.
                .child(sheet.clone())
        })
    }
}
