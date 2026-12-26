//! What a query tab and a question are to each other: one opened from the
//! other stays that question's, and a change to it goes back as its new
//! version, its filters where they were. The same for an answer about a
//! question or a query: it goes back where it was asked from.

use std::rc::Rc;
use std::time::Duration;

use gpui::{Context, PromptLevel, SharedString, Window};
use sequelizer_engine::Transaction;
use sequelizer_sql::blanks::Filled;
use sequelizer_sql::{changes_rows, changes_structure};

use super::assistant::about::Origin;
use super::questions::{Replaced, Taken};
use super::{QueryTab, Shell};
use crate::editor::SqlEditor;

/// A query quicker than this is run again without a second thought.
const QUICK: Duration = Duration::from_secs(1);

/// The question a query tab's SQL is.
#[derive(Debug, Clone)]
pub(super) struct AsQuestion {
    pub id: i64,
    /// Its SQL as the question has it, the filters filled in.
    kept: Box<str>,
    /// Where each filter was.
    places: Rc<[Filled]>,
    pub changed: bool,
}

/// What puts SQL in a question.
#[derive(Debug, Clone, Copy)]
enum From {
    /// The query tab of this number.
    Tab(u32),
    /// The answer of the turn with this id.
    Answer(u64),
}

impl QueryTab {
    /// Its SQL is question `id`'s from here on.
    pub(super) fn is_question(&mut self, id: i64, places: Rc<[Filled]>, cx: &gpui::App) {
        self.question = Some(AsQuestion {
            id,
            kept: self.editor.read(cx).slice(0..usize::MAX).into(),
            places,
            changed: false,
        });
    }

    /// Whether its SQL is still the question's, after an edit.
    pub(super) fn hold_against_question(&mut self, editor: &SqlEditor) {
        if let Some(question) = &mut self.question {
            question.changed = *editor.slice(0..usize::MAX) != *question.kept;
        }
    }
}

impl Shell {
    /// Question `id` in a query tab: the one it is in already, else one of
    /// its own.
    pub(super) fn open_question_sql(
        &mut self,
        (id, places): (i64, Rc<[Filled]>),
        sql: &str,
        title: &SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let same = |tab: &QueryTab| {
            let question = tab.question.as_ref();
            question.is_some_and(|q| q.id == id && !q.changed && *q.kept == *sql)
        };
        if let Some(index) = self.tabs.iter().position(same) {
            self.show_tab(index, window, cx);
            return;
        }
        self.new_tab(sql, window, cx);
        if let Some(tab) = self.tabs.last_mut() {
            tab.title = Some(SharedString::clone(title)); // a cheap reference
            tab.is_question(id, places, cx);
        }
        cx.notify();
    }

    /// The query in front came with its answer being looked at: it is run
    /// again here, so the rows don't have to be asked for twice. Only what
    /// was quick, where the environment isn't protected, and never over a
    /// run, a result or a transaction of the person's own.
    pub(super) fn run_arrived(&mut self, took: Option<Duration>, cx: &mut Context<Self>) {
        let quick = took.is_some_and(|took| took < QUICK);
        let free = self.questions.reader().read(cx).is_unprotected()
            && self.txn.state() == Transaction::Idle
            && self.tabs.iter().all(|tab| tab.running.is_none());
        let Some(tab) = self.tabs.get(self.active).filter(|_| quick && free) else {
            return;
        };
        if tab.object.is_some() || tab.grids().any(|grid| !grid.read(cx).is_empty()) {
            return;
        }
        // An entity handle, which the run borrows beside the window.
        let (number, editor) = (tab.number, tab.editor.clone());
        let (dialect, text) = (self.source.dialect, editor.read(cx).text());
        let ranges = sequelizer_sql::statements(dialect, text);
        let changes = changes_rows(dialect, text) || changes_structure(dialect, text);
        if let [one] = ranges.as_slice()
            && !changes
        {
            self.run(number, &editor, std::slice::from_ref(one), cx);
        }
    }

    /// The run bar's button: keeps the query as a question, shows the one
    /// it is, or gives that one what was changed here.
    pub(super) fn save_or_show_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        match &tab.question {
            None => self.save_tab_as_question(window, cx),
            Some(question) if !question.changed => {
                self.show_question(question.id, window, cx);
            }
            Some(question) => {
                let (id, number) = (question.id, tab.number);
                let taken = Taken {
                    sql: tab.editor.read(cx).slice(0..usize::MAX).into(),
                    places: Some(Rc::clone(&question.places)),
                    sure: false,
                };
                self.put_in_question(id, taken, From::Tab(number), window, cx);
            }
        }
    }

    /// The answer of the turn with this id goes where it was asked from.
    pub(super) fn answer_home(&mut self, turn: u64, window: &mut Window, cx: &mut Context<Self>) {
        let assistant = self.assistant.read(cx);
        let Some((about, (sql, name, _))) = assistant.about_of(turn).zip(assistant.to_keep(turn))
        else {
            return;
        };
        match about.from {
            Origin::Question(id) => {
                let taken = Taken {
                    sql: sql.trim().trim_end_matches(';').trim_end().into(),
                    places: about.places.as_ref().map(Rc::clone),
                    sure: false,
                };
                self.put_in_question(id, taken, From::Answer(turn), window, cx);
            }
            Origin::Query(number) => {
                // Both outlive this look at the conversation.
                let (sql, asked) = (sql.to_owned(), Rc::clone(about));
                let index = number.and_then(|number| self.tab_index(number));
                let place = index.and_then(|index| {
                    let text = self.tabs.get(index)?.editor.read(cx);
                    let text = text.slice(0..usize::MAX);
                    // Only where it is, whole and once.
                    let was = asked.sql.trim_end_matches(';').trim_end();
                    let mut found = text.match_indices(was);
                    let (at, _) = found.next().filter(|_| found.next().is_none())?;
                    let after = text.get(at + was.len()..)?;
                    let whole = after.trim_start();
                    (whole.is_empty() || whole.starts_with(';'))
                        .then_some((index, at..at + was.len()))
                });
                let Some((index, range)) = place else {
                    // Closed or changed since: it is never written over.
                    self.open_answer(&name.into(), &sql, window, cx);
                    return;
                };
                let came = self.came_from(None, cx);
                self.show_tab(index, window, cx);
                if let Some(tab) = self.tabs.get_mut(index) {
                    let new = sql.trim().trim_end_matches(';').trim_end();
                    tab.editor.update(cx, |editor, cx| {
                        editor.mark_from_here(cx);
                        editor.replace_part(range, new, cx);
                    });
                    tab.came = came;
                }
                self.tab_edited(index, cx);
                cx.notify();
            }
            Origin::Tile(_) => {}
        }
    }

    /// The app changed the SQL of the tab at `index`: what an edit by hand
    /// would have told.
    pub(super) fn tab_edited(&mut self, index: usize, cx: &Context<Self>) {
        if let Some(tab) = self.tabs.get_mut(index) {
            // An entity handle is a cheap reference.
            let editor = tab.editor.clone();
            tab.hold_against_question(editor.read(cx));
        }
        self.note_tabs(cx);
    }

    /// Question `id` asks what was `taken` from here on. Where one of its
    /// filters would go, the person says first.
    fn put_in_question(
        &self,
        id: i64,
        taken: Taken,
        from: From,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        // The job's own copy: asked again, it is sent again.
        let sent = taken.clone();
        let putting = self
            .questions
            .view
            .update(cx, |view, cx| view.replace_sql(id, sent, cx));
        cx.spawn_in(window, async move |shell, cx| {
            let Some(done) = putting.await else { return };
            shell
                .update_in(cx, |shell, window, cx| match done {
                    Replaced::Done(places) => shell.put_in(id, places, from, window, cx),
                    Replaced::Loses(filters) => {
                        Self::ask_to_lose(id, &filters, (taken, from), window, cx);
                    }
                })
                // The window closed meanwhile.
                .ok();
        })
        .detach();
    }

    fn put_in(
        &mut self,
        id: i64,
        places: Box<[Filled]>,
        from: From,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match from {
            From::Tab(number) => {
                if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.number == number) {
                    tab.is_question(id, places.into(), cx);
                }
            }
            From::Answer(turn) => {
                self.assistant.update(cx, |assistant, cx| {
                    assistant.kept_as(turn, (id, Box::default()), cx);
                });
                self.question_by_answer(id, window, cx);
            }
        }
        cx.notify();
    }

    fn ask_to_lose(
        id: i64,
        filters: &str,
        (taken, from): (Taken, From),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let asked = format!("Update the question without {filters}?");
        let detail = "This query no longer compares a column with it the way the question \
                      does. The version before is kept in the question\u{2019}s versions.";
        let answer = window.prompt(
            PromptLevel::Info,
            &asked,
            Some(detail),
            &["Update", "Save as a new question", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |shell, cx| {
            let pressed = answer.await;
            shell
                .update_in(cx, |shell, window, cx| match (pressed, from) {
                    (Ok(0), _) => {
                        let taken = Taken {
                            sure: true,
                            ..taken
                        };
                        shell.put_in_question(id, taken, from, window, cx);
                    }
                    (Ok(1), From::Tab(_)) => shell.save_tab_as_question(window, cx),
                    (Ok(1), From::Answer(turn)) => shell.keep_answer(turn, window, cx),
                    _ => {}
                })
                // The window closed meanwhile.
                .ok();
        })
        .detach();
    }
}
