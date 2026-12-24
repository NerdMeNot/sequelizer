//! Dashboards in its window: the section's hold and what its events do.

use gpui::{Context, Entity, Focusable as _, Subscription, Window, div, prelude::*, px};
use sequelizer_engine::Surface;
use sequelizer_engine::chart::Look;
use sequelizer_engine::question::{Asks, CameFrom};
use sequelizer_store::NewQuestion;

use super::put::{PutEvent, PutSheet};
use super::{Dashboards, DashboardsEvent};
use crate::shell::finder::Finder;
use crate::shell::questions::{KeptFrom, QuestionsEvent};
use crate::shell::{Shell, came, sql_chip};
use crate::theme::Palette;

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
        self.refresh_tray(cx);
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
            DashboardsEvent::OpenQuery { sql, title } => {
                self.new_tab(sql, window, cx);
                if let Some(tab) = self.tabs.last_mut() {
                    // A title is a cheap shared string.
                    tab.title = Some(title.clone());
                }
                cx.notify();
            }
            DashboardsEvent::Listed => {
                self.questions.view.update(cx, |_, cx| cx.notify());
                self.answers_on_dashboards(cx);
                if self.finding {
                    self.finder.update(cx, Finder::refresh);
                }
            }
            DashboardsEvent::Write => self.new_tab("", window, cx),
            DashboardsEvent::Ask(about) => {
                self.ask_about(None, window, cx);
                if let Some((title, sql)) = about
                    && self.converse_shown()
                    && let Some(sql) = sql_chip(sql)
                {
                    let title = title.clone(); // a cheap shared string
                    self.converse
                        .view
                        .update(cx, |view, cx| view.attach_query(title, sql, window, cx));
                }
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
                    Some(id) => shell.put_question(id, *on, window, cx),
                    None => shell.keep_and_put(turn, name, *on, cx),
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

    /// Keeps the answer as a question called `name`, then puts it on.
    fn keep_and_put(&self, turn: u64, name: &str, on: Option<i64>, cx: &mut Context<Self>) {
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

    /// Question `id` goes on dashboard `on`, or on a new one, which is then
    /// shown to be named and arranged.
    pub(in crate::shell) fn put_question(
        &mut self,
        id: i64,
        on: Option<i64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match on {
            Some(on) => self
                .dashboards
                .view
                .update(cx, |view, cx| view.put_on(on, id, cx)),
            None => self.new_dashboard(Some(id), window, cx),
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

    /// The bar over a dashboard an answer led to.
    pub(in crate::shell) fn dashboard_came_bar(
        &self,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<gpui::Div> {
        let (id, came) = self.dashboards.came.as_ref()?;
        if self.dashboards.view.read(cx).shown() != Some(*id) {
            return None;
        }
        self.way_back(came, palette, cx, |shell, window, cx| {
            if let Some((_, came)) = shell.dashboards.came.take() {
                shell.back_to(&came, window, cx);
            }
        })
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
