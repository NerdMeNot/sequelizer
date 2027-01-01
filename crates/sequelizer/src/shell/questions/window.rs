//! Questions in its window: the section's hold, what its events do, and
//! the box that saves one over whichever page asked.

use std::rc::Rc;

use gpui::{
    Context, Entity, Focusable as _, ParentElement as _, SharedString, Styled as _, Subscription,
    Window, div, prelude::*, px,
};
use sequelizer_engine::Surface;
use sequelizer_engine::chart::{Chart, Look};
use sequelizer_engine::question::{Asks, CameFrom};
use sequelizer_sql::build;
use sequelizer_store::{NewQuestion, Question};

use super::reader::{self, Reader};
use super::save::{Found, QuestionSheet, QuestionSheetEvent};
use super::sheet::Sheet;
use super::{Faster, KeptFrom, Questions, QuestionsEvent};
use crate::assets::Icon;
use crate::charts::events;
use crate::shell::assistant::Assistant;
use crate::shell::table::TableView;
use crate::shell::{ObjectTab, Pending, Shell, came};
use crate::theme::Palette;
use crate::windows::{self, Then};

/// What led to a question.
enum Way {
    /// An answer in Converse.
    Answer(came::CameFrom),
    /// A finding of Optimise's, by its key, and the SQL the question took
    /// from it.
    Finding(Box<str>, Box<str>),
}

/// The section, and what it holds while other sections are shown.
pub(in crate::shell) struct QuestionsHold {
    pub view: Entity<Questions>,
    reader: Entity<Reader>,
    /// "Save as a question", while open.
    sheet: Option<(Entity<QuestionSheet>, Subscription)>,
    /// The question another section opened, and the way back.
    came: Option<(i64, Way)>,
    _events: Subscription,
}

impl QuestionsHold {
    pub(in crate::shell) fn new(
        assistant: &Entity<Assistant>,
        window: &Window,
        cx: &mut Context<Shell>,
    ) -> Self {
        let reader = reader::reader(cx);
        // An entity handle is a cheap reference.
        let shared = reader.clone();
        let view = cx.new(|cx| Questions::new(shared, assistant.downgrade(), cx));
        let events = cx.subscribe_in(&view, window, Shell::on_questions);
        Self {
            view,
            reader,
            sheet: None,
            came: None,
            _events: events,
        }
    }

    /// The session answers are read through, for Dashboards too.
    pub(in crate::shell) fn reader(&self) -> Entity<Reader> {
        // An entity handle is a cheap reference.
        self.reader.clone()
    }
}

impl Shell {
    /// Whether Questions is shown: the rail's section is lit.
    pub(in crate::shell) fn questions_shown(&self) -> bool {
        self.surface == Surface::Questions
    }

    /// Shows Questions, as it was left.
    pub(in crate::shell) fn open_questions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.surface = Surface::Questions;
        self.load_conversations(cx);
        self.questions
            .view
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
        cx.notify();
    }

    /// Tells Questions which database the window is on.
    pub(in crate::shell) fn place_questions(&self, cx: &mut Context<Self>) {
        let scope = self.link.scope();
        let key = self.knowledge_key(scope.connection, scope.database);
        let id = self.saved.as_ref().map(|saved| saved.id);
        let reader = &self.questions.reader;
        // Whether it is the first connection, or goes elsewhere than the
        // one before, under whatever name.
        let (first, elsewhere) = if let Some(connection) = self.link.connection() {
            // A handle on the connection's queue, and the reader's own copy
            // of what it is saved as.
            let (like, saved) = (crate::db::Connection::clone(connection), self.saved.clone());
            reader.update(cx, |reader, _| {
                let before = reader.window();
                let first = before.is_none();
                let elsewhere = before.is_some_and(|before| !before.goes_where(connection));
                reader.set_like(like, saved);
                (first, elsewhere)
            })
        } else {
            reader.update(cx, |reader, _| reader.let_go());
            (false, false)
        };
        let place = key.clone(); // each section keeps its own
        events::place(self.window_id, key.clone(), cx);
        self.dashboards
            .view
            .update(cx, |view, cx| view.set_place(place, id, elsewhere, cx));
        self.questions
            .view
            .update(cx, |view, cx| view.set_place(key, id, elsewhere, cx));
        if first {
            // What was opened without a connection is read now.
            self.questions.view.update(cx, Questions::connected);
            self.dashboards
                .view
                .update(cx, crate::shell::dashboards::Dashboards::connected);
        }
        self.place_optimise(cx);
        self.place_monitor(cx);
        self.place_lake(cx);
    }

    /// The catalog was read: Questions finds columns and filters in it.
    pub(in crate::shell) fn questions_source(&self, cx: &mut Context<Self>) {
        // The section holds a source of its own; the catalog is shared.
        let source = self.source.clone();
        let same = source.clone(); // Dashboards' own; the catalog is shared
        let also = source.clone(); // and Optimise's
        self.optimise
            .view
            .update(cx, |view, cx| view.set_source(also, cx));
        self.dashboards
            .view
            .update(cx, |view, cx| view.set_source(same, cx));
        self.questions
            .view
            .update(cx, |view, cx| view.set_source(source, cx));
    }

    fn on_questions(
        &mut self,
        view: &Entity<Questions>,
        event: &QuestionsEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            QuestionsEvent::OpenQuery {
                sql,
                title,
                question: Some((id, places)),
                took,
            } => {
                let question = (*id, Rc::clone(places));
                self.open_question_sql(question, sql, title, window, cx);
                self.run_arrived(*took, cx);
            }
            QuestionsEvent::OpenQuery {
                sql,
                title,
                question: None,
                took,
            } => {
                self.new_tab(sql, window, cx);
                if let Some(tab) = self.tabs.last_mut() {
                    // A title is a cheap shared string.
                    tab.title = Some(title.clone());
                }
                self.run_arrived(*took, cx);
                cx.notify();
            }
            QuestionsEvent::Ask(about) => {
                // The conversation's own: the event goes once all heard it.
                self.ask_about_this(about.as_deref().cloned(), window, cx);
            }
            QuestionsEvent::Thread(id) => {
                self.show_conversation(*id, window, cx);
            }
            QuestionsEvent::Save(new) => {
                let (folders, source) = (view.read(cx).folders(), self.source.clone());
                // The sheet's own copy: Cancel leaves the page as it was.
                let new = Box::<NewQuestion>::clone(new);
                let sheet = cx.new(|cx| QuestionSheet::new(new, folders, source, window, cx));
                self.show_question_sheet(sheet, KeptFrom::Questions, window, cx);
            }
            QuestionsEvent::Tell(question) => {
                let folders = view.read(cx).folders();
                let question: &Question = question;
                let sheet = cx.new(|cx| QuestionSheet::tell(question, folders, window, cx));
                self.show_question_sheet(sheet, KeptFrom::Questions, window, cx);
            }
            QuestionsEvent::Put(id, on) => self.put_question(*id, &(*on).into(), window, cx),
            QuestionsEvent::PutThere(id, on) => self.put_there(*id, *on, window, cx),
            QuestionsEvent::Elsewhere(id, saved) => {
                // Opened once this is drawn.
                let (saved, then) = (saved.id, Then::See(Pending::Question(*id)));
                cx.defer(move |cx| windows::open_saved(saved, then, windows::Place::Here, cx));
            }
            QuestionsEvent::Dashboard(id) => self.show_dashboard(*id, window, cx),
            QuestionsEvent::Listed => self.questions_listed(cx),
            QuestionsEvent::Kept(id, folder, from) => {
                self.question_kept(*id, folder, from, cx);
                self.read_uses(cx);
                if let KeptFrom::Put { on, .. } | KeptFrom::PutQuery { on, .. } = from {
                    self.put_question(*id, on, window, cx);
                }
            }
        }
    }

    /// What was saved from elsewhere is question `id`: it says so there.
    fn question_kept(&mut self, id: i64, folder: &str, from: &KeptFrom, cx: &mut Context<Self>) {
        match from {
            KeptFrom::Questions => {}
            KeptFrom::Query(number, places) => {
                if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.number == *number) {
                    tab.is_question(id, Rc::clone(places), cx);
                }
            }
            KeptFrom::PutQuery { number, .. } => self.tab_is_question(*number, id, cx),
            KeptFrom::Table(view) => {
                view.update(cx, |view, cx| view.set_question(Some(id), cx))
                    // Its tab closed meanwhile.
                    .ok();
            }
            KeptFrom::Answer(turn) | KeptFrom::Put { turn, .. } => {
                self.assistant.update(cx, |assistant, cx| {
                    assistant.kept_as(*turn, (id, folder.into()), cx);
                });
            }
        }
        cx.notify();
    }

    /// The questions were read again: Query's list names them too, and
    /// nothing says it is saved as one that is gone.
    fn questions_listed(&mut self, cx: &mut Context<Self>) {
        let all = self.questions.view.read(cx).all();
        let named: Vec<(i64, SharedString)> = all
            .iter()
            .map(|q| (q.id, SharedString::from(q.name.to_string())))
            .collect();
        // The answers' own copies of the folders' names.
        let folders: Vec<(i64, Box<str>)> = all.iter().map(|q| (q.id, q.folder.clone())).collect();
        let gone = |id: i64| folders.iter().all(|(one, _)| *one != id);
        for tab in &mut self.tabs {
            tab.question = tab.question.take().filter(|question| !gone(question.id));
            if let Some(view) = tab.object.as_ref().and_then(ObjectTab::table)
                && view.read(cx).question().is_some_and(gone)
            {
                view.update(cx, |view, cx| view.set_question(None, cx));
            }
        }
        self.assistant
            .update(cx, |assistant, _| assistant.questions_are(&folders));
        self.dashboards
            .view
            .update(cx, |view, cx| view.questions_listed(cx));
        self.saved_sql
            .update(cx, |list, cx| list.set_questions(named, cx));
        if self.finding {
            self.finder
                .update(cx, crate::shell::finder::Finder::refresh);
        }
        cx.notify();
    }

    /// Shows question `id` on its page.
    pub(in crate::shell) fn show_question(
        &mut self,
        id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_questions(window, cx);
        self.questions.view.update(cx, |view, cx| {
            if !view.must_finish(cx) {
                view.show(id, cx);
            }
        });
    }

    /// The question an answer was kept as, with the way back to it.
    pub(in crate::shell) fn question_by_answer(
        &mut self,
        id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let all = self.questions.view.read(cx).all();
        let folder = all.iter().find(|q| q.id == id).map(|q| &*q.folder);
        let here = folder
            .filter(|folder| !folder.is_empty())
            .map(|folder| format!("Saved in {folder}."));
        self.questions.came = self
            .came_from(here.as_deref(), cx)
            .map(|came| (id, Way::Answer(came)));
        self.show_question(id, window, cx);
    }

    /// The question that asks what Optimise wrote another way asks it that
    /// way from here on.
    pub(in crate::shell) fn use_in_question(
        &mut self,
        question: Faster,
        key: &str,
        said: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The bar's own: it stands while this SQL is in use.
        let way = Way::Finding(key.into(), question.sql.clone());
        self.questions.came = Some((question.id, way));
        self.open_questions(window, cx);
        self.questions
            .view
            .update(cx, |view, cx| view.use_faster(question, said.into(), cx));
    }

    /// Back to what led to the question shown.
    pub(in crate::shell) fn leave_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.questions.came.take() {
            Some((_, Way::Answer(came))) => self.back_to(&came, window, cx),
            Some((_, Way::Finding(key, _))) => self.back_to_finding(&key, window, cx),
            None => {}
        }
    }

    /// The bar over a question another section led to.
    pub(in crate::shell) fn question_came_bar(
        &self,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<gpui::Div> {
        let (id, came) = self.questions.came.as_ref()?;
        if self.questions.view.read(cx).shown() != Some(*id) {
            return None;
        }
        let back = Self::leave_question;
        match came {
            Way::Answer(_) if !self.conversation_led_here() => None,
            Way::Finding(..) if !self.optimise_led_here() => None,
            Way::Answer(came) => self.way_back(came, palette, cx, back),
            Way::Finding(_, sql) => {
                let in_use = self.questions.view.read(cx).in_use(*id) == Some(sql);
                let said = if in_use {
                    "From Optimise. The new version is in use."
                } else {
                    "From Optimise."
                };
                Some(came::bar_back(Icon::Gauge, said.into(), palette, cx, back))
            }
        }
    }

    /// "Save as question", for SQL from elsewhere.
    fn save_as_question(
        &mut self,
        found: Found<'_>,
        from: KeptFrom,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (folders, source) = (self.questions.view.read(cx).folders(), self.source.clone());
        let sheet = cx.new(|cx| QuestionSheet::of_sql(found, folders, source, window, cx));
        self.show_question_sheet(sheet, from, window, cx);
    }

    /// The query tab in front, as a question: its whole text is one query.
    pub(in crate::shell) fn save_tab_as_question(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab().filter(|tab| tab.object.is_none()) else {
            return;
        };
        let sql = tab.editor.read(cx).slice(0..usize::MAX).to_string();
        let (suggested, look) = tab.chart.read(cx).to_keep(cx);
        let name = tab.title.as_ref().map_or(suggested, ToString::to_string);
        let found = Found {
            sql: &sql,
            name: &name,
            came: CameFrom::Query,
            look,
        };
        let from = KeptFrom::Query(tab.number, Rc::default());
        self.save_as_question(found, from, window, cx);
    }

    /// An answer in a conversation, as a question.
    pub(in crate::shell) fn keep_answer(
        &mut self,
        turn: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let assistant = self.assistant.read(cx);
        let thread = assistant.thread();
        let Some((sql, name, chart)) = assistant.to_keep(turn) else {
            return;
        };
        let sql = sql.to_owned(); // the sheet is made while the answer may change
        let found = Found {
            sql: &sql,
            name: &name,
            came: CameFrom::Conversation(thread),
            look: Look::of(chart),
        };
        self.save_as_question(found, KeptFrom::Answer(turn), window, cx);
    }

    /// A table's Data, as it is filtered, as a question that can still be
    /// changed by picking.
    pub(in crate::shell) fn save_table_as_question(
        &mut self,
        view: &Entity<TableView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let built = view.read(cx).to_keep(cx);
        let (folders, source) = (self.questions.view.read(cx).folders(), self.source.clone());
        let Some(sql) = build::write(source.dialect, &built) else {
            return;
        };
        let new = NewQuestion {
            name: built.suggests().into(),
            came: CameFrom::Explorer,
            asks: Asks {
                sql: sql.into(),
                built: Some(built),
                ..Asks::default()
            },
            look: Look::of(Chart::Table),
            ..NewQuestion::default()
        };
        let sheet = cx.new(|cx| QuestionSheet::new(Box::new(new), folders, source, window, cx));
        self.show_question_sheet(sheet, KeptFrom::Table(view.downgrade()), window, cx);
    }

    fn show_question_sheet(
        &mut self,
        sheet: Entity<QuestionSheet>,
        from: KeptFrom,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let events = cx.subscribe_in(&sheet, window, move |shell, _, event, window, cx| {
            shell.questions.sheet = None;
            let view = &shell.questions.view;
            match event {
                QuestionSheetEvent::Closed => {}
                QuestionSheetEvent::Tell {
                    id,
                    name,
                    answers,
                    folder,
                } => {
                    // The store's own copies.
                    let told = (name.clone(), answers.clone(), folder.clone());
                    view.update(cx, |view, cx| view.tell(*id, told, cx));
                }
                QuestionSheetEvent::Save(new) => {
                    // The store's own copy.
                    let (new, from) = (NewQuestion::clone(new), from.clone());
                    // Its values became filters there: where, for the tab.
                    let from = match from {
                        KeptFrom::Query(number, _) => {
                            // The sheet's own: it goes with this look at it.
                            let sheet = Sheet::new(new.asks.clone(), Look::default());
                            let kept = sheet.as_kept(shell.source.dialect, super::today());
                            KeptFrom::Query(number, kept.unwrap_or_default().1.into())
                        }
                        from => from,
                    };
                    let folder = new.folder.clone(); // said where it was saved
                    view.update(cx, |view, cx| {
                        view.save_new(
                            new,
                            move |view, saved, cx| match (saved, from) {
                                (Ok(id), KeptFrom::Questions) => view.show(id, cx),
                                (Ok(id), from) => {
                                    cx.emit(QuestionsEvent::Kept(id, folder, from));
                                }
                                (Err(reason), _) => view.trouble(reason),
                            },
                            cx,
                        );
                    });
                }
            }
            if shell.questions_shown() {
                shell
                    .questions
                    .view
                    .read(cx)
                    .focus_handle(cx)
                    .focus(window, cx);
            } else if shell.converse_shown() {
                shell.open_converse(window, cx);
            } else {
                shell.show_tab(shell.active, window, cx);
            }
            cx.notify();
        });
        self.questions.sheet = Some((sheet, events));
        cx.notify();
    }

    /// The box over the page.
    pub(in crate::shell) fn question_sheet(&self, palette: &Palette) -> Option<gpui::Div> {
        self.questions.sheet.as_ref().map(|(sheet, _)| {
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
