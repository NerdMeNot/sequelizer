//! The window's side of the assistant: what it is told of where the window
//! is, and every way into a conversation.

use gpui::{App, Context, Entity, Focusable as _, SharedString, Subscription, Window, prelude::*};
use sequelizer_engine::{ObjectKind, Surface};
use sequelizer_store::{SavedConnection, Scope};

use super::assistant::about::{About, Origin};
use super::assistant::converse::{ConverseEvent, ConverseView};
use super::assistant::{self, Assistant, AssistantEvent, Place};
use super::conversations::{ConversationEvent, ConversationList};
use super::finder::Finder;
use super::meaning::{self, Meaning, MeaningEvent};
use super::sections::QueryList;
use super::{
    AI_HINT, ASKED_BYTES, ConverseHold, CopyConversation, EditWithAi, GoBack, GoForward, Link,
    MeaningHold, NewConversation, ObjectTab, Shell, ShowChanged, ShowDatabase, ShowDiagram,
    ShowSaved, Shown, dashboards, engine_for_ai, monitor, questions,
};
use crate::ai_switch;
use crate::db::Connection;

impl Shell {
    /// Where what is known about the window's database is kept.
    pub(super) fn known_place(&self, label: &str, connection: &Connection) -> meaning::kept::Place {
        let own = self.own_database(connection.database());
        meaning::kept::Place {
            key: self.knowledge_key(label, connection.database()),
            group: own.map(|saved| (saved.group.id, saved.id)),
            connection: self.saved.as_ref().map(|saved| saved.id),
            label: label.into(),
            database: connection.database().into(),
            // The place's own copy.
            environment: self.environment().cloned(),
            dialect: connection.capabilities().dialect,
            comments: connection.capabilities().comments,
        }
    }

    /// Asks this environment's statistics about `asked`, for `meaning`:
    /// once a day at most, and no table row is read.
    pub(super) fn compare_meaning(
        &self,
        meaning: &Entity<Meaning>,
        asked: &[(sequelizer_context::Name, Vec<Box<str>>)],
        cx: &mut Context<Self>,
    ) {
        // The connection's task owns the request; the store's, the names.
        let asked = asked.to_vec();
        let Some(connection) = self.link.connection() else {
            meaning.update(cx, |meaning, cx| meaning.compared(asked, None, cx));
            return;
        };
        let reading = connection.column_stats(asked.clone());
        let meaning = meaning.downgrade();
        cx.spawn(async move |_, cx| {
            // Couldn't be read: what is known is used as it is.
            let found = reading.await.ok();
            meaning
                .update(cx, |meaning, cx| meaning.compared(asked, found, cx))
                .ok();
        })
        .detach();
    }

    /// What one row of `table` is, where anyone has said.
    pub(super) fn means(&self, table: &sequelizer_context::Name, cx: &App) -> Option<SharedString> {
        let meaning = self.meaning.as_ref()?.view.read(cx);
        let row = meaning.facts_of(table)?.row.as_ref()?;
        // Drawn text owns its words.
        Some(row.to_string().into())
    }

    /// What is known about the database the window is connected to, read
    /// once for its page and its tables' Meaning tabs; another database
    /// starts afresh.
    pub(super) fn place_meaning(&mut self, cx: &mut Context<Self>) {
        let Link::Open { label, connection } = &self.link else {
            return;
        };
        let place = self.known_place(label, connection);
        let kept = self
            .meaning
            .as_ref()
            .filter(|hold| hold.view.read(cx).is_about(&place));
        if let Some(hold) = kept {
            // Its environment may have changed.
            hold.view.update(cx, |view, cx| view.set_place(place, cx));
        } else {
            let catalog = self.explorer.read(cx).shared_catalog();
            let assistant = self.assistant.downgrade();
            let shared = (assistant, Entity::clone(&self.uses));
            let view = cx.new(|cx| Meaning::new(place, catalog, shared, cx));
            let events = cx.subscribe(&view, |shell, view, event, cx| {
                if let MeaningEvent::Compare(asked) = event {
                    shell.compare_meaning(&view, asked, cx);
                }
                if let MeaningEvent::Read = event {
                    shell.tell_all(cx);
                }
                if let MeaningEvent::Changed = event {
                    shell
                        .assistant
                        .update(cx, |assistant, cx| assistant.refresh(cx));
                }
            });
            let reader = self.questions.reader().downgrade();
            view.update(cx, |view, _| view.read_through(reader));
            self.assistant
                .update(cx, |assistant, cx| assistant.set_meaning(&view, cx));
            self.meaning = Some(MeaningHold {
                view,
                _events: events,
            });
        }
        let Some(hold) = &self.meaning else { return };
        let known = hold.view.downgrade();
        self.questions
            .view
            .update(cx, |view, _| view.set_meaning(Some(known)));
        for tab in &self.tabs {
            // Entity handles are cheap references.
            let meaning = Entity::clone(&hold.view);
            match tab.object.as_ref().map(|object| &object.view) {
                Some(Shown::Arrived(page)) => {
                    page.update(cx, |page, cx| page.set_meaning(meaning, cx));
                }
                Some(Shown::Table(table)) => {
                    table.update(cx, |table, cx| table.set_meaning(meaning, cx));
                }
                Some(Shown::Schema(page)) => {
                    page.update(cx, |page, cx| page.set_meaning(meaning, cx));
                }
                Some(Shown::Diagram(page)) => {
                    page.update(cx, |page, cx| page.set_meaning(meaning, cx));
                }
                Some(Shown::Other(page)) => {
                    page.update(cx, |page, cx| page.set_meaning(meaning, cx));
                }
                Some(Shown::Changed(page)) => {
                    page.update(cx, |page, cx| page.set_meaning(meaning, cx));
                }
                _ => {}
            }
        }
    }

    /// Goes where an answer's link leads, once the person pressed it.
    pub(super) fn go(
        &mut self,
        going: &assistant::Going,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match going {
            assistant::Going::Query => self.new_tab("", window, cx),
            assistant::Going::Database => self.show_page(window, cx),
            assistant::Going::Saved => {
                self.show_query_list(QueryList::Saved, window, cx);
            }
            assistant::Going::Monitor => {
                self.monitor.came = self.came_from(None, cx);
                self.open_monitor(window, cx);
            }
            assistant::Going::Optimise => {
                self.optimise.came = self.came_from(None, cx);
                self.open_optimise(window, cx);
            }
            assistant::Going::Table {
                schema,
                table,
                column,
            } => {
                self.open_object(schema, table, ObjectKind::Table, true, true, window, cx);
                let shown = self
                    .tabs
                    .get(self.active)
                    .and_then(|tab| tab.object.as_ref());
                if let (Some(column), Some(Shown::Table(view))) =
                    (column, shown.map(|object| &object.view))
                {
                    view.update(cx, |view, cx| view.point_at(column, cx));
                }
            }
        }
    }

    /// Shows what is known where a conversation's button leads.
    pub(super) fn show_known(
        &mut self,
        place: &assistant::describe::Known,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use assistant::describe::Known;
        if let Known::Table(name) = place {
            let (schema, name) = (&name.schema, &name.table);
            self.open_object(schema, name, ObjectKind::Table, true, true, window, cx);
            return;
        }
        self.show_page(window, cx);
        if let Some(hold) = &self.meaning {
            hold.view.update(cx, |meaning, cx| match place {
                Known::History => meaning.open_past(cx),
                Known::Asked => meaning.open_asked(cx),
                Known::Waiting => meaning.open_review(cx),
                _ => meaning.close_pages(cx),
            });
        }
    }

    /// Opens `table` on its Meaning tab, asking about `line`, which
    /// differs on this environment.
    pub(super) fn ask_differs(
        &mut self,
        table: &sequelizer_context::Name,
        line: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (schema, name) = (&table.schema, &table.table);
        self.open_object(schema, name, ObjectKind::Table, true, true, window, cx);
        let shown = self
            .tabs
            .get(self.active)
            .and_then(|tab| tab.object.as_ref());
        if let Some(Shown::Table(view)) = shown.map(|object| &object.view) {
            view.update(cx, |view, cx| view.ask_differs(line, cx));
        }
    }

    /// Shows Converse in place of the list and the tabs: the conversation
    /// as it was left, or a new one.
    pub(super) fn open_converse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ai_on(cx) {
            return;
        }
        self.surface = Surface::Converse;
        self.load_conversations(cx);
        self.assistant
            .update(cx, |assistant, cx| assistant.refresh(cx));
        self.converse
            .view
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
        cx.notify();
    }

    /// Whether Converse is shown: the rail's section is lit.
    pub(crate) fn converse_shown(&self) -> bool {
        self.surface == Surface::Converse
    }

    /// Converse, drawing the assistant and its conversations.
    pub(super) fn converse_view(
        assistant: &Entity<Assistant>,
        conversations: &Entity<ConversationList>,
        (questions, dashboards): (
            &questions::window::QuestionsHold,
            &dashboards::window::DashboardsHold,
        ),
        window: &Window,
        cx: &mut Context<Self>,
    ) -> ConverseHold {
        // What the person runs themselves goes through Questions' session.
        assistant.update(cx, |assistant, _| {
            assistant.read_through(&questions.reader());
        });
        // Entity handles are cheap references.
        let (assistant, conversations) = (assistant.clone(), conversations.clone());
        let found_in = (questions.view.clone(), dashboards.view.clone());
        let view = cx.new(|cx| ConverseView::new(assistant, conversations, found_in, cx));
        let events =
            cx.subscribe_in(
                &view,
                window,
                |shell, _, event: &ConverseEvent, _, cx| match event {
                    ConverseEvent::Slow => {
                        shell.monitor.view.update(cx, monitor::Monitor::say_slow);
                    }
                    ConverseEvent::Access(access) => {
                        if let Some(saved) = shell.saved.as_mut() {
                            saved.ai_access = *access;
                        }
                    }
                },
            );
        ConverseHold {
            view,
            _events: events,
        }
    }

    /// The window's assistant, and what its events do.
    pub(super) fn assistant_view(
        window: &Window,
        cx: &mut Context<Self>,
    ) -> (Entity<Assistant>, Subscription) {
        let assistant = cx.new(Assistant::new);
        let assistant_events = cx.subscribe_in(
            &assistant,
            window,
            |shell, _, event: &AssistantEvent, window, cx| match event {
                AssistantEvent::Ask(question) => shell.ask_assistant(question, window, cx),
                AssistantEvent::OpenSql(sql) => {
                    shell.opened_by_answer(None, window, cx, |shell, window, cx| {
                        shell.new_tab(sql, window, cx);
                    });
                }
                AssistantEvent::OpenAnswer { name, sql, took } => {
                    shell.open_answer(name, sql, window, cx);
                    shell.run_arrived(*took, cx);
                }
                AssistantEvent::Slow(slow) => shell.open_slow(slow, window, cx),
                AssistantEvent::Dashboard(id, question) => {
                    shell.dashboard_by_answer((*id, *question), window, cx);
                }
                AssistantEvent::Put(turn) => shell.put_answer(*turn, window, cx),
                AssistantEvent::Keep(turn) => shell.keep_answer(*turn, window, cx),
                AssistantEvent::Question(id) => {
                    let id = *id;
                    shell.question_by_answer(id, window, cx);
                }
                AssistantEvent::Open(about) => shell.open_about(about, window, cx),
                AssistantEvent::OnTile(turn, onto) => {
                    shell.answer_on_tile(*turn, *onto, window, cx);
                }
                AssistantEvent::Home(turn) => shell.answer_home(*turn, window, cx),
                AssistantEvent::Settle(page) => {
                    // The event's page, copied out for the change.
                    let page = *page;
                    shell.open_converse(window, cx);
                    shell
                        .converse
                        .view
                        .update(cx, |view, cx| view.settle(page, window, cx));
                }
                AssistantEvent::Kept => shell.conversations_changed(cx),
                AssistantEvent::Go(going) => {
                    let column = match going {
                        assistant::Going::Table { column, .. } => column.as_deref(),
                        _ => None,
                    };
                    shell.opened_by_answer(column, window, cx, |shell, window, cx| {
                        shell.go(going, window, cx);
                    });
                }
                AssistantEvent::Waits(held) => {
                    let here = format!("These wait on {}.{}.", held.schema, held.table);
                    shell.monitor.came = shell.came_from(Some(&here), cx);
                    shell.open_monitor(window, cx);
                }
                AssistantEvent::EndWait(held) => {
                    let ending = monitor::Ending {
                        pid: held.by,
                        open: held.open,
                        waiting: held.waiting,
                    };
                    shell.opened_by_answer(None, window, cx, |shell, window, cx| {
                        shell.open_ending(ending, window, cx);
                    });
                }
                AssistantEvent::AskTable(table) => shell.go_on_about(table, window, cx),
                AssistantEvent::Known(place) => {
                    shell.opened_by_answer(None, window, cx, |shell, window, cx| {
                        shell.show_known(place, window, cx);
                    });
                }
                AssistantEvent::Differs(table, line) => {
                    shell.opened_by_answer(None, window, cx, |shell, window, cx| {
                        shell.ask_differs(table, line, window, cx);
                    });
                }
            },
        );
        (assistant, assistant_events)
    }

    /// Goes on with the conversation shown, `table` going with what is
    /// typed next.
    pub(super) fn go_on_about(&self, table: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.converse_shown() {
            self.converse
                .view
                .update(cx, |view, cx| view.attach(table, window, cx));
        } else {
            self.assistant.update(cx, |assistant, cx| {
                let table = assistant.dialect().said(table);
                assistant.compose(&format!("In {table}, "), cx);
                assistant.focus_handle(cx).focus(window, cx);
            });
        }
    }

    /// A new conversation, about `table` when one is named.
    pub(super) fn ask_about(
        &mut self,
        table: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ai_on(cx) {
            return;
        }
        self.assistant.update(cx, Assistant::forget);
        self.open_converse(window, cx);
        self.converse_afresh(window, cx);
        if let Some(table) = table {
            self.converse
                .view
                .update(cx, |view, cx| view.attach(table, window, cx));
        }
    }

    /// A new conversation about table or view `name`, the question begun
    /// with its `column` where there is one.
    pub(super) fn ask_about_column(
        &mut self,
        name: &sequelizer_context::Name,
        column: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ask_about(Some(&name.to_string()), window, cx);
        if let Some(column) = column.filter(|_| self.converse_shown()) {
            let begun = format!("{}.{column}: ", name.table);
            self.assistant
                .update(cx, |assistant, cx| assistant.compose(&begun, cx));
        }
    }

    /// Every change to what is known, on the database's page.
    pub(super) fn show_meaning_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_page(window, cx);
        if let Some(hold) = &self.meaning {
            hold.view.update(cx, Meaning::open_past);
        }
    }

    /// A new conversation about the query tab in front, its SQL with it.
    pub(super) fn ask_about_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab().filter(|tab| tab.object.is_none()) else {
            return;
        };
        let sql = tab.editor.read(cx).slice(0..ASKED_BYTES);
        let about = About::new(tab.name(), Origin::Query(Some(tab.number)), sql);
        self.ask_about_this(about, window, cx);
    }

    /// A new conversation about a query, a question or a tile.
    pub(super) fn ask_about_this(
        &mut self,
        about: Option<About>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.assistant.read(cx).busy() && self.ai_on(cx) {
            // An answer is being written: it isn't stopped for this, which
            // goes with the question asked after it.
            self.open_converse(window, cx);
        } else {
            self.ask_about(None, window, cx);
        }
        if about.is_some() && self.converse_shown() {
            self.assistant
                .update(cx, |assistant, cx| assistant.set_about(about, cx));
        }
    }

    /// Shows what a question was about, with the way back to it.
    pub(super) fn open_about(
        &mut self,
        about: &About,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match about.from {
            Origin::Tile(ref tile) => self.dashboard_of(tile, window, cx),
            Origin::Question(id) => self.question_by_answer(id, window, cx),
            Origin::Query(Some(number)) if self.tab_index(number).is_some() => {
                self.show_tab_number(number, window, cx);
            }
            Origin::Query(_) => self.opened_by_answer(None, window, cx, |shell, window, cx| {
                shell.new_tab(&about.sql, window, cx);
            }),
        }
    }

    /// Another conversation is shown in Converse: nothing added to the last
    /// one's question goes with it, and typing goes to its question box.
    pub(super) fn converse_afresh(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.converse.view.update(cx, ConverseView::clear);
        self.converse
            .view
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
    }

    /// A conversation with nothing asked yet, in Converse.
    pub(super) fn new_conversation(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.assistant.update(cx, Assistant::forget);
        self.converse_afresh(window, cx);
    }

    /// Converse's list, and what its clicks do: a conversation is shown;
    /// one forgotten while shown is left.
    pub(super) fn conversation_view(
        window: &Window,
        cx: &mut Context<Self>,
    ) -> (Entity<ConversationList>, Subscription) {
        let list = cx.new(ConversationList::new);
        let events = cx.subscribe_in(
            &list,
            window,
            |shell, _, event: &ConversationEvent, window, cx| match event {
                ConversationEvent::Open(id) => {
                    let id = *id;
                    shell
                        .assistant
                        .update(cx, |assistant, cx| assistant.open_thread(id, cx));
                    shell.converse_afresh(window, cx);
                    let words = shell.conversations.read(cx).searched(id, cx);
                    if let Some(words) = words {
                        shell
                            .converse
                            .view
                            .update(cx, |view, cx| view.look_in_next(&words, cx));
                    }
                }
                // Go to anything finds them by name, and Questions says
                // which one a question came from.
                ConversationEvent::Read => {
                    if shell.finding {
                        shell.finder.update(cx, Finder::refresh);
                    }
                    let threads = shell
                        .conversations
                        .read(cx)
                        .threads()
                        .iter()
                        .map(|t| (t.id, SharedString::from(t.title.to_string())))
                        .collect();
                    shell
                        .questions
                        .view
                        .update(cx, |view, cx| view.set_threads(threads, cx));
                }
                ConversationEvent::New => shell.new_conversation(window, cx),
                ConversationEvent::Forgot(id) => {
                    let id = *id;
                    shell.assistant.update(cx, |assistant, cx| {
                        if assistant.thread() == Some(id) {
                            assistant.forget(cx);
                        }
                    });
                }
            },
        );
        (list, events)
    }

    /// A conversation was kept or changed: the list, if shown, reads it
    /// again, and marks the one the assistant shows.
    pub(super) fn conversations_changed(&self, cx: &mut Context<Self>) {
        let shown = self.assistant.read(cx).thread();
        let open = self.converse_shown();
        self.conversations.update(cx, |list, cx| {
            list.set_shown(shown, cx);
            if open {
                list.reload(cx);
            }
        });
        self.read_uses(cx);
    }

    /// Where the window is, for what works on its database.
    pub(super) fn place_here(&self) -> Option<Place> {
        let Link::Open { label, connection } = &self.link else {
            return None;
        };
        Some(Place {
            // Copies of whoever asks: read in tasks of their own.
            label: label.clone(),
            database: connection.database().into(),
            engine: engine_for_ai(connection).into(),
            // The assistant's place outlives this borrow of the window.
            environment: self.environment().cloned(),
            saved: self.saved.clone(),
            knowledge: self.knowledge_key(label, connection.database()),
            connection: Connection::clone(connection),
        })
    }

    /// Tells the assistant and the sections which database this is.
    pub(super) fn place_sections(&self, cx: &mut Context<Self>) {
        self.place_assistant(cx);
        self.place_questions(cx);
    }

    /// Tells the assistant which connection the window is on.
    pub(super) fn place_assistant(&self, cx: &mut Context<Self>) {
        let Some(place) = self.place_here() else {
            return;
        };
        Self::dev_remember(&place, cx);
        self.assistant.update(cx, |assistant, cx| {
            assistant.set_place(place, cx);
            assistant.refresh(cx);
        });
    }

    /// The saved connection, while the window is on its own database.
    pub(super) fn own_database(&self, database: &str) -> Option<&SavedConnection> {
        self.saved.as_ref().filter(|s| *s.database == *database)
    }

    /// The saved connection, while the window is connected to its own
    /// database: what is kept of it is compared with no other's tables.
    pub(super) fn on_its_own(&self) -> Option<&SavedConnection> {
        self.own_database(self.link.connection()?.database())
    }

    /// Where knowledge about `database` is kept: its database's, when it
    /// is this saved connection's own; else this connection's.
    pub(super) fn knowledge_key(&self, label: &str, database: &str) -> (Box<str>, Box<str>) {
        self.own_database(database).map_or_else(
            || (label.into(), database.into()),
            |saved| {
                let key = sequelizer_store::database_key(saved.group.id);
                (key.into(), Box::default())
            },
        )
    }

    /// Whether AI is on for this window's connection: nothing of it is
    /// shown or done otherwise.
    pub(super) fn ai_on(&self, cx: &App) -> bool {
        ai_switch::on(self.saved.as_ref().map(|saved| saved.id), cx)
    }

    /// AI was turned on or off, here or in the whole app, or the window's
    /// connection became another: what it shows of AI follows. Turned off,
    /// what the AI is doing ends too, and what it did stays.
    pub(super) fn ai_switched(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on = self.ai_on(cx);
        for tab in &self.tabs {
            tab.editor.update(cx, |editor, cx| {
                editor.set_hint(on.then_some(AI_HINT), cx);
            });
            for grid in tab.grids() {
                grid.update(cx, |grid, cx| {
                    grid.offer_fix(on);
                    cx.notify();
                });
            }
        }
        if ai_switch::is_off(self.saved.as_ref().map(|saved| saved.id), cx) {
            if self.editing.is_some() {
                self.close_edit(false, window, cx);
            }
            for tab in &self.tabs {
                if let Some(view) = tab.object.as_ref().and_then(ObjectTab::table) {
                    view.update(cx, |view, cx| view.stop_narrowing(cx));
                }
            }
            self.assistant.update(cx, Assistant::turned_off);
            self.questions
                .view
                .update(cx, questions::Questions::stop_reshaping);
            self.dashboards
                .view
                .update(cx, dashboards::Dashboards::stop_reshaping);
            if let Some(meaning) = &self.meaning {
                meaning.view.update(cx, Meaning::turned_off);
            }
            if self.converse_shown() {
                self.show_tab(self.active, window, cx);
            }
        } else if on {
            self.assistant
                .update(cx, |assistant, cx| assistant.refresh(cx));
        }
        cx.notify();
    }

    /// Asks `question` in the conversation shown, or as it was left.
    pub(super) fn ask_assistant(
        &mut self,
        question: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ai_on(cx) {
            return;
        }
        if !self.converse_shown() {
            self.open_converse(window, cx);
        }
        self.assistant
            .update(cx, |assistant, cx| assistant.ask(question, cx));
    }

    /// The inline edit open goes on with the tables just read.
    pub(super) fn tables_read(&self, cx: &mut Context<Self>) {
        if let Some((_, edit, _)) = &self.editing {
            let catalog = self.assistant.read(cx).catalog();
            edit.update(cx, |edit, cx| edit.tables_read(catalog, cx));
        }
    }

    /// Saved SQL and the database's own page: places the window shows.
    pub(super) fn place_actions(root: gpui::Div, cx: &Context<Self>) -> gpui::Div {
        root.on_action(cx.listener(|shell, _: &ShowSaved, window, cx| {
            shell.show_query_list(QueryList::Saved, window, cx);
        }))
        .on_action(cx.listener(|shell, _: &ShowDatabase, window, cx| {
            shell.show_page(window, cx);
        }))
        .on_action(cx.listener(|shell, _: &ShowChanged, window, cx| {
            shell.open_changed(window, cx);
        }))
        .on_action(cx.listener(|shell, _: &ShowDiagram, window, cx| {
            shell.show_diagram(window, cx);
        }))
        .on_action(cx.listener(|shell, _: &GoBack, window, cx| {
            shell.go_back(window, cx);
        }))
        .on_action(cx.listener(|shell, _: &GoForward, window, cx| {
            shell.go_forward(window, cx);
        }))
    }

    pub(super) fn assistant_actions(root: gpui::Div, cx: &Context<Self>) -> gpui::Div {
        root.on_action(cx.listener(|shell, _: &EditWithAi, window, cx| {
            shell.edit_with_ai(window, cx);
        }))
        .on_action(cx.listener(|shell, _: &NewConversation, window, cx| {
            if shell.ai_on(cx) {
                shell.open_converse(window, cx);
                shell.new_conversation(window, cx);
            }
        }))
        .on_action(cx.listener(|shell, _: &CopyConversation, window, cx| {
            if shell.assistant.read(cx).has_turns() {
                shell.copy_for_debugging(window, cx);
            } else {
                // Nothing to copy: where one is asked, or opened from before.
                shell.open_converse(window, cx);
            }
        }))
    }

    /// Reads the connection's conversations again.
    pub(super) fn load_conversations(&self, cx: &mut Context<Self>) {
        let Scope {
            connection,
            database,
        } = self.link.scope();
        let shown = self.assistant.read(cx).thread();
        self.conversations.update(cx, |list, cx| {
            list.set_shown(shown, cx);
            list.load(connection, database, cx);
        });
    }
}
