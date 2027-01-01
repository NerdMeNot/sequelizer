//! What a click in the lists opens: tables and every other object, the
//! database's own page, and the page a window arrives on.

use gpui::{App, Context, Entity, Focusable as _, SharedString, Window, prelude::*};
use sequelizer_engine::{ObjectKind, Surface};
use sequelizer_store::{SavedConnection, Scope};

use super::arrived::{self, ArrivedEvent, ArrivedView};
use super::database::{DatabaseEvent, DatabaseView};
use super::explorer::ExplorerEvent;
use super::finder::Mode;
use super::import::{Import, ImportInto};
use super::meaning::Meaning;
use super::meaning::table::TableMeaningEvent;
use super::object::{self, ObjectEvent, ObjectView};
use super::table::{self, TableEvent, TableView};
use super::{Link, Login, ObjectTab, Shell, Shown, has_screen};
use crate::grid::ResultGrid;
use crate::local::Local;

impl Shell {
    pub(super) fn explored(
        &mut self,
        event: &ExplorerEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ExplorerEvent::Open {
                schema,
                name,
                kind,
                keep,
                beside,
            } => self.open_object(schema, name, *kind, *keep, *beside, window, cx),
            ExplorerEvent::Query(sql) => self.new_tab(sql, window, cx),
            ExplorerEvent::Refresh => self.read_structure(cx),
            ExplorerEvent::Changed => self.open_changed(window, cx),
            ExplorerEvent::Kept(what) => self.open_kept(*what, window, cx),
            ExplorerEvent::Database(database) => {
                self.change_database(database, Login::AsOpen, window, cx);
            }
            ExplorerEvent::Environments => self.open_database(window, cx),
            ExplorerEvent::Known => self.show_page(window, cx),
            ExplorerEvent::About(schema) => self.open_schema(schema, window, cx),
            ExplorerEvent::Diagram(schema) => self.open_diagram(schema, None, window, cx),
            ExplorerEvent::Places => self.toggle_places(cx),
            ExplorerEvent::Find(text) => {
                // `SEQUELIZER_DEV_COMMANDS=1` opens ⌘K instead, for screenshots.
                let mode = if crate::switches::var_os("SEQUELIZER_DEV_COMMANDS").is_some() {
                    Mode::Commands
                } else {
                    Mode::Go
                };
                self.find(text, mode, window, cx);
            }
        }
    }

    /// Opens an object as the explorer asks: what opening it runs goes in
    /// the preview tab (or a tab of its own) and runs, so the person sees
    /// the statement as well as its rows.
    #[expect(
        clippy::too_many_arguments,
        reason = "the explorer's request, unpacked"
    )]
    pub(super) fn open_object(
        &mut self,
        schema: &str,
        name: &str,
        kind: ObjectKind,
        keep: bool,
        beside: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Got back, the connection reads the tab opened here again.
        self.wake(cx);
        let Some(connection) = self.link.connection() else {
            return;
        };
        // A kind with a screen opens even with no statement (a type).
        if !has_screen(kind) && connection.open_sql(schema, name, kind).is_none() {
            return;
        }
        // One tab an object: opened again, it is gone back to as it is.
        if let Some(index) = self.object_tab((schema, name, kind), cx) {
            self.show_tab(index, window, cx);
            if let Some(tab) = self.tabs.get_mut(index) {
                tab.preview &= !keep && !beside;
            }
            return;
        }
        let reused = (!beside)
            .then(|| self.tabs.iter().position(|tab| tab.preview))
            .flatten();
        let index = if let Some(index) = reused {
            self.show_tab(index, window, cx);
            index
        } else {
            self.new_tab("", window, cx);
            self.tabs.len().saturating_sub(1)
        };
        self.fill_object(index, schema, name, kind, window, cx);
        if let Some(tab) = self.tabs.get_mut(index) {
            tab.preview = !keep && !beside;
        }
    }

    /// The tab that shows this object, or will once it is
    /// looked at.
    pub(super) fn object_tab(&self, object: (&str, &str, ObjectKind), cx: &App) -> Option<usize> {
        self.tabs
            .iter()
            .position(|tab| tab.shows_object(cx).is_some_and(|shown| shown == object))
    }

    /// Shows object `schema.name` in the tab at `index`, reading it now.
    pub(super) fn fill_object(
        &mut self,
        index: usize,
        schema: &str,
        name: &str,
        kind: ObjectKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(connection) = self.link.connection() else {
            return;
        };
        let screen = has_screen(kind);
        let Some(sql) = connection
            .open_sql(schema, name, kind)
            .or_else(|| screen.then(String::new))
        else {
            return;
        };
        // The tab's own copy of the name, for its title.
        let title = SharedString::from(name.to_owned());
        let object = if kind == ObjectKind::Table {
            self.table_view(schema, name, index, window, cx)
        } else if screen {
            self.object_view(schema, name, kind, index, window, cx)
        } else {
            None
        };
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        // A table's Data is read by its key once its details come; its
        // statement waits in the editor in case it has no key. Other
        // screens run nothing until the person asks.
        let run = object.is_none();
        tab.object = object;
        tab.title = Some(title);
        self.explorer
            .update(cx, |explorer, cx| explorer.opened(schema, name, kind, cx));
        // A tab brought back that never opened no longer waits.
        tab.waiting = None;
        tab.editor.update(cx, |editor, cx| {
            editor.replace_all(&sql, cx);
            if run {
                editor.run_statement(cx);
            }
        });
        // The tab shows the object only now.
        self.note_tabs(cx);
        cx.notify();
    }

    /// The view of table `schema.name` for the tab at `index`, reading its
    /// details now. Its Data is the tab's results.
    pub(super) fn table_view(
        &self,
        schema: &str,
        name: &str,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<ObjectTab> {
        let (Link::Open { connection, .. }, Some(tab)) = (&self.link, self.tabs.get(index)) else {
            return None;
        };
        let opened = table::Opened {
            schema,
            name,
            // Entity handles are cheap references.
            grid: tab.results.clone(),
            // The editor holds the source; the catalog in it is shared.
            source: self.source.clone(),
            // Typed to commit edits on production.
            confirm: self.typed_name(),
            uses: Entity::clone(&self.uses),
            can: self.can(),
            saved: self.saved.as_ref().map(|saved| saved.id),
        };
        let view = cx.new(|cx| {
            let mut view = TableView::new(opened, window, cx);
            if let Some(hold) = &self.meaning {
                // Entity handles are cheap references.
                view.set_meaning(Entity::clone(&hold.view), cx);
            }
            view.load(connection, cx);
            view
        });
        let events = cx.subscribe_in(
            &view,
            window,
            |shell, view, event: &TableEvent, window, cx| match event {
                TableEvent::Refresh => {
                    if let Some(connection) = shell.link.connection() {
                        view.update(cx, |view, cx| view.load(connection, cx));
                    }
                    if let Some(meaning) = &shell.meaning {
                        meaning.view.update(cx, Meaning::refresh);
                    }
                }
                TableEvent::Gone => shell.leave_gone(window, cx),
                TableEvent::ReadProfile => {
                    if let Some(connection) = shell.link.connection() {
                        view.update(cx, |view, cx| view.read_profile(connection, cx));
                    }
                }
                TableEvent::OpenSql(sql) => shell.new_tab(sql, window, cx),
                TableEvent::Lake(event) => shell.on_lake(event, window, cx),
                TableEvent::Keep => shell.save_table_as_question(view, window, cx),
                TableEvent::Question(id) => shell.show_question(*id, window, cx),
                TableEvent::Kept(what) => shell.open_kept(*what, window, cx),
                TableEvent::Diagram { schema, name } => {
                    shell.open_diagram(schema, Some(name), window, cx);
                }
                TableEvent::Open { schema, name } => {
                    shell.open_object(schema, name, ObjectKind::Table, true, true, window, cx);
                }
                TableEvent::Ask(column) => {
                    let name = view.read(cx).qualified();
                    shell.ask_about_column(&name, column.as_deref(), window, cx);
                }
                TableEvent::AskThis(words) => {
                    let name = view.read(cx).qualified();
                    shell.ask_about(Some(&name.to_string()), window, cx);
                    if shell.converse_shown() {
                        let assistant = Entity::clone(&shell.assistant);
                        assistant.update(cx, |assistant, cx| assistant.compose(words, cx));
                    }
                }
                TableEvent::Filtered => {
                    if let Some(connection) = shell.link.connection() {
                        view.update(cx, |view, cx| view.read_data(connection, cx));
                    }
                }
                TableEvent::Narrow => {
                    let assistant = shell.assistant.downgrade();
                    view.update(cx, |view, cx| view.narrow_by(assistant, window, cx));
                }
                TableEvent::Commit => shell.commit_edits(view, window, cx),
                TableEvent::Export => {
                    if let Some(connection) = shell.link.connection() {
                        view.update(cx, |view, cx| view.start_export(connection, window, cx));
                    }
                }
                TableEvent::Audit { what, outcome } => {
                    shell.audit(what, outcome, Surface::Work, cx);
                }
                TableEvent::History => shell.show_meaning_history(window, cx),
                TableEvent::Comments(name, comments) => {
                    // The tab keeps where it came from.
                    shell.open_comments(name.clone(), comments, window, cx);
                }
                TableEvent::Import(dialog) => shell.run_import(dialog, cx),
                TableEvent::Imported { schema, name } => {
                    shell.imported(schema, name, window, cx);
                }
                TableEvent::NoKey => shell
                    .run_own_statement(|shown| matches!(shown, Shown::Table(v) if v == view), cx),
            },
        );
        view.read(cx).focus_handle(cx).focus(window, cx);
        Some(ObjectTab {
            view: Shown::Table(view),
            _events: events,
        })
    }

    /// Runs the statement waiting in the editor of the tab showing what
    /// `is_shown` picks: its rows come through the server's cursor.
    pub(super) fn run_own_statement(
        &self,
        is_shown: impl Fn(&Shown) -> bool,
        cx: &mut Context<Self>,
    ) {
        let tab = self
            .tabs
            .iter()
            .find(|tab| tab.object.as_ref().is_some_and(|o| is_shown(&o.view)));
        if let Some(tab) = tab {
            tab.editor.update(cx, |editor, cx| editor.run_statement(cx));
        }
    }

    /// Commits a table's reviewed edits. The connection holds one cursor,
    /// which committing ends: the tab reading from it stops reading.
    /// Keeps what the person did in the audit log: from a table view (a
    /// Work screen) or another section.
    pub(super) fn audit(&self, what: &str, outcome: &str, surface: Surface, cx: &Context<Self>) {
        let Link::Open { label, connection } = &self.link else {
            return;
        };
        // Copied into the job: the store's thread outlives this call.
        let (label, database): (Box<str>, Box<str>) = (label.clone(), connection.database().into());
        let (what, outcome): (Box<str>, Box<str>) = (what.into(), outcome.into());
        cx.global::<Local>().send(move |store| {
            let entry = sequelizer_store::Audit {
                scope: Scope {
                    connection: &label,
                    database: &database,
                },
                actor: sequelizer_store::Actor::Person,
                surface,
                sql: &what,
                question: None,
                approved_by: None,
                outcome: &outcome,
            };
            // What it records is already done (the file is written):
            // a failed write here can't undo or stop it.
            let done = store.audit(&entry);
            store.noted(done);
        });
    }

    pub(super) fn commit_edits(
        &mut self,
        view: &Entity<TableView>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(connection) = self.link.connection() else {
            return;
        };
        if let Some(owner) = self.cursor_owner.take()
            && let Some(other) = self.tab_index(owner).and_then(|i| self.tabs.get(i))
        {
            for grid in other.grids() {
                grid.update(cx, ResultGrid::release);
            }
        }
        view.update(cx, |view, cx| view.commit(connection, window, cx));
    }

    /// The screen of a view, materialized view, function, sequence or
    /// type, for the tab at `index`, reading its details now. If it holds
    /// rows, its Data is the tab's results.
    pub(super) fn object_view(
        &self,
        schema: &str,
        name: &str,
        kind: ObjectKind,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<ObjectTab> {
        let (Link::Open { connection, .. }, Some(tab)) = (&self.link, self.tabs.get(index)) else {
            return None;
        };
        let opened = object::Opened {
            schema,
            name,
            kind,
            grid: kind.has_rows().then(|| tab.results.clone()),
            security_invoker: connection.capabilities().view_security_invoker,
            // The editor holds the source; the catalog in it is shared.
            source: self.source.clone(),
        };
        let view = cx.new(|cx| {
            let mut view = ObjectView::new(opened, cx);
            if let Some(hold) = &self.meaning {
                // Entity handles are cheap references.
                view.set_meaning(Entity::clone(&hold.view), cx);
            }
            view.load(connection, cx);
            view
        });
        let events = cx.subscribe_in(
            &view,
            window,
            |shell, view, event: &ObjectEvent, window, cx| match event {
                ObjectEvent::Refresh => {
                    if let Some(connection) = shell.link.connection() {
                        view.update(cx, |view, cx| view.load(connection, cx));
                    }
                }
                ObjectEvent::Gone => shell.leave_gone(window, cx),
                ObjectEvent::Rows => shell
                    .run_own_statement(|shown| matches!(shown, Shown::Other(v) if v == view), cx),
                ObjectEvent::OpenSql(sql) => shell.new_tab(sql, window, cx),
                ObjectEvent::Open { schema, name, kind } => {
                    shell.open_object(schema, name, *kind, true, true, window, cx);
                }
                ObjectEvent::Ask => {
                    let name = view.read(cx).qualified();
                    shell.ask_about_column(&name, None, window, cx);
                }
                ObjectEvent::Meaning(asked) => {
                    let name = view.read(cx).qualified();
                    match asked {
                        TableMeaningEvent::History => shell.show_meaning_history(window, cx),
                        TableMeaningEvent::Ask(column) => {
                            shell.ask_about_column(&name, Some(column), window, cx);
                        }
                        // The tab keeps where it came from.
                        TableMeaningEvent::Comments(name, comments) => {
                            shell.open_comments(name.clone(), comments, window, cx);
                        }
                    }
                }
            },
        );
        view.read(cx).focus_handle(cx).focus(window, cx);
        Some(ObjectTab {
            view: Shown::Other(view),
            _events: events,
        })
    }

    /// The database's own page, as the window's first tab; `new` says what
    /// it was saved as. Still connecting, it is read once that is done, as
    /// every open tab is.
    pub(super) fn open_arrived(&mut self, new: bool, window: &mut Window, cx: &mut Context<Self>) {
        let label = match &self.link {
            Link::Open { label, .. }
            | Link::Connecting { label, .. }
            | Link::Offline { label, .. } => {
                // The page's own copy.
                Box::clone(label)
            }
        };
        let opened = arrived::Opened {
            label,
            // The page's own copy, for what it was saved as.
            saved: self.saved.clone().map(|saved| (saved, new)),
        };
        let connection = self.link.connection();
        let view = cx.new(|cx| {
            let mut view = ArrivedView::new(opened, cx);
            if let Some(connection) = connection {
                view.load(connection, cx);
            }
            view
        });
        let events = cx.subscribe_in(&view, window, |shell, _, event, window, cx| {
            shell.arrived(event, window, cx);
        });
        self.new_tab("", window, cx);
        let Some(tab) = self.tabs.last_mut() else {
            return;
        };
        tab.object = Some(ObjectTab {
            view: Shown::Arrived(view),
            _events: events,
        });
        // Not the database's name: a table of it is often called the same.
        tab.title = Some("Overview".into());
        if let Some(object) = &tab.object {
            object.focus(window, cx);
        }
        self.place_meaning(cx);
        cx.notify();
    }

    /// The database's own page: its tab, or a new one once closed.
    pub(super) fn show_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = self
            .tabs
            .iter()
            .position(|tab| tab.object.as_ref().is_some_and(ObjectTab::is_arrived));
        match open {
            Some(index) => self.show_tab(index, window, cx),
            None => self.open_arrived(false, window, cx),
        }
    }

    /// From the tab of something dropped or renamed to the database's page,
    /// it and the list read again.
    pub(super) fn leave_gone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.read_structure(cx);
        self.show_page(window, cx);
        self.reload_page(cx);
    }

    pub(super) fn arrived(
        &mut self,
        event: &ArrivedEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ArrivedEvent::Ask => self.ask_about(None, window, cx),
            ArrivedEvent::OpenTable { schema, name } => {
                self.open_object(schema, name, ObjectKind::Table, true, true, window, cx);
            }
            ArrivedEvent::ShowSchema(name) => {
                self.show_list(true, cx);
                self.explorer
                    .update(cx, |explorer, cx| explorer.show_schema(name, cx));
                cx.notify();
            }
            ArrivedEvent::Meaning(table) => self.show_meaning_of(table, window, cx),
            ArrivedEvent::OpenKept(what) => self.open_kept(*what, window, cx),
            ArrivedEvent::AboutSchema(name) => self.open_schema(name, window, cx),
            ArrivedEvent::NewQuery => self.new_tab("", window, cx),
            ArrivedEvent::CreateTable => {
                self.new_tab(crate::db::first_table_sql(self.source.dialect), window, cx);
            }
            ArrivedEvent::ImportFile => {
                let place = ImportInto {
                    dialect: self.source.dialect,
                    schema: self.explorer.read(cx).place_to_create(),
                    table: None,
                    confirm: self.typed_name(),
                };
                if let Some(page) = self.page() {
                    page.update(cx, |page, cx| page.choose_import(place, window, cx));
                }
            }
            ArrivedEvent::Import(dialog) => self.run_import(dialog, cx),
            ArrivedEvent::Imported { schema, name } => self.imported(schema, name, window, cx),
            ArrivedEvent::Refresh => self.reload_page(cx),
            ArrivedEvent::Diagram => self.show_diagram(window, cx),
            ArrivedEvent::Switch(database) => {
                self.change_database(database, Login::AsOpen, window, cx);
            }
            ArrivedEvent::Changed(saved) => {
                // The window's own copy of the settings.
                let saved = SavedConnection::clone(saved);
                self.moved_to(saved, cx);
            }
        }
    }

    /// Shows the database's own screen (its environments): its tab if
    /// one is open, otherwise a new one.
    pub(super) fn open_database(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self
            .tabs
            .iter()
            .position(|tab| tab.object.as_ref().is_some_and(ObjectTab::is_database))
        {
            self.show_tab(index, window, cx);
            return;
        }
        let Some(saved) = &self.saved else {
            return;
        };
        let (group, here) = (
            (saved.group.id, saved.group.name.to_string().into()),
            saved.id,
        );
        let view = cx.new(|cx| DatabaseView::new(group, here, cx));
        let events = cx.subscribe_in(
            &view,
            window,
            |shell, _, event: &DatabaseEvent, window, cx| match event {
                DatabaseEvent::OpenTable { schema, name } => {
                    shell.open_object(schema, name, ObjectKind::Table, true, true, window, cx);
                }
            },
        );
        self.new_tab("", window, cx);
        let Some(tab) = self.tabs.last_mut() else {
            return;
        };
        tab.object = Some(ObjectTab {
            view: Shown::Database(view),
            _events: events,
        });
        tab.title = Some("Environments".into());
        if let Some(object) = &tab.object {
            object.focus(window, cx);
        }
        cx.notify();
    }

    /// Checks or imports what `dialog` holds.
    pub(super) fn run_import(&self, dialog: &Entity<Import>, cx: &mut Context<Self>) {
        if let Some(connection) = self.link.connection() {
            dialog.update(cx, |dialog, cx| dialog.run(connection, cx));
        }
    }

    /// An import made a table: it opens, and the lists read it in.
    pub(super) fn imported(
        &mut self,
        schema: &str,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.read_structure(cx);
        self.reload_page(cx);
        self.open_object(schema, name, ObjectKind::Table, true, false, window, cx);
    }

    pub(super) fn reload_page(&self, cx: &mut Context<Self>) {
        if let (Some(connection), Some(page)) = (self.link.connection(), self.page()) {
            page.update(cx, |page, cx| page.load(connection, cx));
        }
        if let Some(meaning) = &self.meaning {
            meaning.view.update(cx, Meaning::refresh);
        }
    }

    /// The database's own page, if its tab is open.
    pub(super) fn page(&self) -> Option<&Entity<ArrivedView>> {
        self.tabs
            .iter()
            .find_map(|tab| match &tab.object.as_ref()?.view {
                Shown::Arrived(view) => Some(view),
                _ => None,
            })
    }
}
