//! The window's connection: made, lost, asked for again, and moved to
//! another database.

use std::sync::Arc;
use std::time::SystemTime;

use gpui::{App, Context, Entity, Subscription, Window, prelude::*};
use sequelizer_engine::{ConnectProblem, ObjectKind};
use sequelizer_store::{Environment, SavedConnection, Scope};

use super::changed::Said;
use super::dev::dev_target;
use super::explorer::Explorer;
use super::finder::Finder;
use super::table::TableView;
use super::{Link, Lists, Login, ObjectTab, Pending, Shell, Shown};
use crate::connect::{Ask, plainly};
use crate::db::{Connection, Credentials, Password, Target};
use crate::editor::Source;
use crate::grid::ResultGrid;
use crate::io::Io;
use crate::local::Local;
use crate::windows::{self, Opening};

impl Shell {
    /// What the window opens with; `new`: saved just now.
    pub(super) fn begin(&mut self, new: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.start_watch(window, cx);
        // A saved connection opens on its database's own page, the editor
        // a ⌘T away. One that isn't saved, and `SEQUELIZER_DEV_RUN`, which
        // types into the first tab, open on the editor.
        let typed = crate::switches::var_os("SEQUELIZER_DEV_RUN").is_some();
        if self.saved.is_some() && !typed {
            self.open_arrived(new, window, cx);
            self.ask_left_off(window, cx);
            cx.on_release(|kept, cx| kept.keep_tabs(cx)).detach();
        } else {
            self.new_tab("", window, cx);
        }
    }

    /// The connection the window opens on: connecting now, or already
    /// open; and the saved connection it is, if it is one.
    pub(super) fn link_of(
        opening: Opening,
        lists: Lists<'_>,
        cx: &mut Context<Self>,
    ) -> (Link, Option<SavedConnection>, Option<bool>) {
        match opening {
            Opening::Connect {
                target,
                credentials,
                label,
                saved,
            } => (
                Self::connect(
                    *target,
                    *credentials,
                    label,
                    saved.as_ref().map(|s| s.id),
                    cx,
                ),
                saved,
                None,
            ),
            Opening::Open {
                saved,
                connection,
                new,
            } => {
                Self::opened(&connection, &saved.name, Some(saved.id), lists, cx);
                (
                    Link::Open {
                        // The window's own copy of the name.
                        label: saved.name.clone(),
                        connection,
                    },
                    Some(saved),
                    Some(new),
                )
            }
            Opening::Offline { saved } => {
                let link = Link::Offline {
                    // The window's own copy of the name.
                    label: saved.name.clone(),
                    why: None,
                    target: windows::target_of(&saved),
                };
                let (_, saved_sql, history) = lists;
                let Scope {
                    connection,
                    database,
                } = link.scope();
                saved_sql.update(cx, |list, cx| list.load(connection, database, cx));
                history.update(cx, |list, cx| list.load(connection, database, cx));
                (link, Some(saved), None)
            }
        }
    }

    /// Shows the Connections window, asked to show `ask`.
    pub(super) fn show_launcher(ask: Ask, cx: &mut Context<Self>) {
        windows::show_launcher(ask, cx);
    }

    /// The connection's environment, when it is a saved one; it decides
    /// the colour the window is marked with.
    pub(super) fn environment(&self) -> Option<&Environment> {
        self.saved
            .as_ref()
            .map(|saved| &saved.environment)
            .or(self.dev_environment.as_ref())
    }

    /// Whether the window's connection is protected. Unknown is not: an
    /// unsaved connection marked by nothing asks nothing extra.
    pub(super) fn protected(&self) -> bool {
        self.environment().is_some_and(Environment::is_protected)
    }

    pub(super) fn connect(
        target: Target,
        credentials: Credentials,
        label: Box<str>,
        saved: Option<i64>,
        cx: &Context<Self>,
    ) -> Link {
        // Kept to connect with again, if this attempt fails.
        let kept = target.clone();
        // Its bastion's trusted keys and its TLS files, as they are now.
        let ready = windows::prepared(target, cx);
        let task = cx.spawn(async move |this, cx| {
            let target = ready.await;
            let opening = cx.update(|cx| Connection::open(cx.global::<Io>(), target, credentials));
            let opened = opening.await;
            this.update(cx, |shell, cx| {
                // Superseded by another connect in the meantime.
                let (label, saved, target) = match &shell.link {
                    Link::Connecting {
                        label,
                        saved,
                        target,
                        ..
                    } => (label.clone(), *saved, target.clone()),
                    _ => return,
                };
                shell.cursor_owner = None;
                // A new connection: whatever was open on the old one ended.
                shell.txn.ended();
                // ⌘P's results point into the old database's listing.
                shell.finding = false;
                shell.link = match opened {
                    Ok(connection) => {
                        shell.asked = None;
                        shell.moving.offline = false;
                        let lists = (&shell.explorer, &shell.saved_sql, &shell.history);
                        Self::opened(&connection, &label, saved, lists, cx);
                        shell.moving.since = Some(SystemTime::now());
                        shell.moving.is_there();
                        // Open tables are read again from the new database.
                        for tab in &mut shell.tabs {
                            if let Some(object) = &tab.object {
                                object.reload(&connection, cx);
                            }
                        }
                        Link::Open {
                            label,
                            connection: Box::new(connection),
                        }
                    }
                    Err(error) => {
                        shell.explorer.update(cx, Explorer::clear);
                        let problem = error.connect_problem();
                        // The password is asked for in the bar, only
                        // where that is what is missing.
                        shell.asked = matches!(
                            problem,
                            ConnectProblem::PasswordNeeded | ConnectProblem::PasswordRefused
                        )
                        .then(|| shell.password_field(cx))
                        .flatten();
                        let why = plainly(problem, &target, &error.to_string());
                        Link::Offline {
                            label,
                            why: Some(why.into()),
                            target,
                        }
                    }
                };
                shell.watch_anew(cx);
                shell.changes_anew(cx);
                shell.place_sections(cx);
                shell.place_meaning(cx);
                // Converse, if shown, lists this connection's conversations.
                if shell.converse_shown() {
                    shell.load_conversations(cx);
                }
                shell.dev_connected(cx);
                cx.notify();
            })
            .ok();
        });
        Link::Connecting {
            label,
            saved,
            target: kept,
            _task: task,
        }
    }

    /// A window that came connected, from its card in Connections, does
    /// what one that connects by itself does once it has.
    pub(super) fn already_connected(&mut self, cx: &mut Context<Self>) {
        if self.link.connection().is_some() {
            self.moving.since = Some(SystemTime::now());
            self.changes_anew(cx);
            self.dev_connected(cx);
        }
    }

    /// A connection opened: the explorer reads its objects, completion its
    /// catalog, and the Connections window learns its version.
    pub(super) fn opened(
        connection: &Connection,
        label: &str,
        saved: Option<i64>,
        (explorer, saved_sql, history): Lists<'_>,
        cx: &mut Context<Self>,
    ) {
        Self::watch_ended(connection, cx);
        explorer.update(cx, |explorer, cx| explorer.load(connection, label, cx));
        let database = connection.database();
        saved_sql.update(cx, |list, cx| list.load(label, database, cx));
        history.update(cx, |list, cx| list.load(label, database, cx));
        Self::load_catalog(connection, label, cx);
        if let Some(id) = saved {
            record_opened(id, connection, cx);
        }
    }

    /// Completion moves from the sample to the real catalog once it is
    /// read, in every tab, and the explorer peeks from it. The store
    /// compares it with the one it cached for `label`'s database and keeps
    /// what changed.
    pub(super) fn load_catalog(connection: &Connection, label: &str, cx: &Context<Self>) {
        let dialect = connection.capabilities().dialect;
        let home = dialect.home_schema();
        let reading = connection.catalog();
        let asked = std::time::Instant::now();
        // The store job's own copies: it runs on the store's thread.
        let (label, database): (Box<str>, Box<str>) = (label.into(), connection.database().into());
        cx.spawn(async move |shell, cx| {
            // Without the catalog, completion keeps the sample; the
            // assistant is told, so it doesn't take the database for empty.
            let (fingerprint, catalog) = match reading.await {
                Ok(read) => read,
                Err(error) => {
                    shell
                        .update(cx, |shell, cx| {
                            shell.assistant.update(cx, |assistant, cx| {
                                assistant.catalog_failed(&error.to_string(), cx);
                            });
                            shell.tables_read(cx);
                        })
                        .ok();
                    return;
                }
            };
            let catalog = Arc::new(catalog);
            let kept = Arc::clone(&catalog);
            // One asked for later, or of the database gone to since, stands.
            let is_newest = shell
                .update(cx, |shell, _| {
                    let here = shell.link.connection().map(Connection::database);
                    here == Some(&*database) && shell.catalogs.takes(asked)
                })
                .unwrap_or(false);
            if !is_newest {
                return;
            }
            shell
                .update(cx, |shell, _| {
                    shell.look.read(&fingerprint);
                    // Its numbers may name something else by now.
                    shell.origins.clear();
                })
                .ok();
            let noting = cx.update(|cx| {
                cx.global::<Local>().ask(move |store| {
                    let scope = Scope {
                        connection: &label,
                        database: &database,
                    };
                    // A failure only costs what is said to have changed.
                    let found = store
                        .note_catalog(scope, &fingerprint, &kept, SystemTime::now())
                        .unwrap_or_default();
                    let unseen = store.unseen_changes(scope).unwrap_or_default();
                    (found, unseen.map(|unseen| Said::of(unseen, &kept, home)))
                })
            });
            shell
                .update(cx, |shell, cx| {
                    shell.explorer.update(cx, |explorer, cx| {
                        explorer.set_catalog(Arc::clone(&catalog), cx);
                    });
                    shell.look_for_group(&catalog, cx);
                    shell.look_for_misfit(&catalog, cx);
                    shell.assistant.update(cx, |assistant, cx| {
                        assistant.set_catalog(Arc::clone(&catalog), cx);
                    });
                    shell.tables_read(cx);
                    if let Some(meaning) = &shell.meaning {
                        meaning
                            .view
                            .update(cx, |view, cx| view.set_catalog(Arc::clone(&catalog), cx));
                    }
                    shell.dev_ask(cx);
                    // ⌘P, if open, can find columns now.
                    shell.finder.update(cx, Finder::refresh);
                    let source = Source {
                        dialect,
                        catalog,
                        search_path: vec![dialect.home_schema().into()],
                    };
                    shell.complete_from(source, cx);
                    shell.call_early_ones(cx);
                    shell.read_uses(cx);
                    for tab in &shell.tabs {
                        // `SEQUELIZER_DEV_SUGGEST=<text>` types it into a
                        // blank query, its completion list open.
                        if let Ok(text) = crate::switches::var("SEQUELIZER_DEV_SUGGEST")
                            && tab.object.is_none()
                            && tab.editor.read(cx).slice(0..1).is_empty()
                        {
                            tab.editor
                                .update(cx, |editor, cx| editor.dev_suggest(&text, cx));
                        }
                    }
                })
                .ok();
            let Some((found, unseen)) = noting.await else {
                return;
            };
            shell
                .update(cx, |shell, cx| shell.changes_noted(&found, unseen, cx))
                .ok();
        })
        .detach();
    }

    /// Opens `table` once the window is connected: now, if it is.
    pub fn open_when_connected(&mut self, what: Pending, cx: &mut Context<Self>) {
        self.pending = Some(what);
        cx.notify();
    }

    /// Every editor, and the sections, complete from `source`.
    fn complete_from(&mut self, source: Source, cx: &mut Context<Self>) {
        self.source = source;
        self.questions_source(cx);
        for tab in &self.tabs {
            // Each editor holds the source; the catalog is shared.
            let source = self.source.clone();
            tab.editor
                .update(cx, |editor, cx| editor.set_source(source, cx));
        }
    }

    /// What was asked for before the connection opened, opened at the
    /// first frame after it did.
    pub(super) fn open_pending(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.link.connection().is_none() {
            return;
        }
        self.open_pending_compare(window, cx);
        if let Some(what) = self.pending.take() {
            cx.defer_in(window, move |shell, window, cx| match what {
                Pending::Table((schema, name)) => {
                    shell.open_object(&schema, &name, ObjectKind::Table, false, false, window, cx);
                }
                Pending::Question(id) => shell.show_question(id, window, cx),
                Pending::Monitor => shell.open_monitor(window, cx),
            });
        }
    }

    /// Where this window's secrets come from when it connects again: the
    /// Keychain for a saved connection, the environment for the
    /// development one. Every window a person opens is a saved
    /// connection's, so there is always one.
    pub(super) fn credentials(&self) -> Option<Credentials> {
        match &self.saved {
            Some(saved) => Some(Credentials::of(saved)),
            None => dev_target().map(|(_, password)| Credentials::password(password)),
        }
    }

    /// The password field, once the server wanted one it didn't get: for a
    /// saved connection, whose password is kept if it is one that is.
    pub(super) fn password_field(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<(Entity<crate::field::TextField>, Subscription)> {
        use sequelizer_store::PasswordFrom;
        let placeholder = match self.saved.as_ref()?.password {
            // Nobody has one to type.
            PasswordFrom::Cloud(_) => return None,
            PasswordFrom::Ask => "Password, not kept",
            PasswordFrom::System => "Password, kept for next time",
        };
        let field = cx.new(|cx| {
            crate::field::TextField::new("", cx)
                .secret()
                .with_placeholder(placeholder)
        });
        let events = cx.subscribe(&field, |shell, _, event: &crate::field::FieldEvent, cx| {
            if *event == crate::field::FieldEvent::Submit {
                shell.connect_asked(cx);
            }
        });
        Some((field, events))
    }

    /// Connects with the password just typed: used once, or for a saved
    /// password, kept once the server accepts it.
    pub(crate) fn connect_asked(&mut self, cx: &mut Context<Self>) {
        let (Link::Offline { label, target, .. }, Some(saved), Some((field, _))) =
            (&self.link, &self.saved, &self.asked)
        else {
            return;
        };
        let typed = field.read(cx).text();
        if typed.is_empty() {
            return;
        }
        let password = if saved.password == sequelizer_store::PasswordFrom::System {
            // Kept once the server accepts it.
            Password::Remember {
                account: crate::db::account_for(saved.id),
                password: typed.into(),
            }
        } else {
            // Used for this connection only, then dropped with it.
            Password::Given(typed.into())
        };
        let credentials = Credentials {
            password,
            ..Credentials::of(saved)
        };
        // The new attempt's own copies: the failed link is replaced.
        let (target, label, id) = (target.clone(), label.clone(), saved.id);
        field.update(cx, |field, cx| field.set_text("", cx));
        self.link = Self::connect(target, credentials, label, Some(id), cx);
        cx.notify();
    }

    /// Connects a window that isn't: where its connection goes now (it may
    /// have been edited), to the database it was on.
    pub(super) fn reconnect(&mut self, cx: &mut Context<Self>) {
        let (Link::Offline { label, target, .. }, Some(credentials)) =
            (&self.link, self.credentials())
        else {
            return;
        };
        // The new attempt's own copies: the link is replaced.
        let label = label.clone();
        let target = match self.where_connected() {
            Some(place) => Target {
                database: target.database.clone(),
                ..place
            },
            None => target.clone(),
        };
        let saved = self.saved.as_ref().map(|s| s.id);
        self.link = Self::connect(target, credentials, label, saved, cx);
        cx.notify();
    }

    /// Connects the window to another database on the same server, with
    /// the saved connection's settings and Keychain secrets. A connection
    /// that isn't saved has none to reconnect with, except the development
    /// one from the environment.
    pub(super) fn switch_database(&self, database: &str, login: Login, cx: &Context<Self>) {
        // Like the open connection when there is one: the Keychain isn't
        // read again for another database on the same server.
        let like = self
            .link
            .connection()
            .filter(|_| login == Login::AsOpen)
            .map(Connection::another);
        let id = self.saved.as_ref().map(|saved| saved.id);
        let (target, credentials, label, id) = if let Some((target, credentials)) = like {
            // The new link's own copy of the name.
            let label = self.link.scope().connection.into();
            (target, credentials, label, id)
        } else if let Some(saved) = &self.saved {
            (
                windows::target_of(saved),
                Credentials::of(saved),
                // The new link's own copy of the name.
                saved.name.clone(),
                Some(saved.id),
            )
        } else if let Some((target, password)) = dev_target() {
            let label = format!("{}@{}/{database}", target.user, target.host);
            (target, Credentials::password(password), label.into(), None)
        } else {
            return;
        };
        let target = Target {
            database: database.into(),
            ..target
        };
        let ready = windows::prepared(target, cx);
        cx.spawn(async move |shell, cx| {
            let target = ready.await;
            shell
                .update(cx, |shell, cx| {
                    for tab in &mut shell.tabs {
                        tab.batch.go_no_further();
                        if let Some(running) = &mut tab.running {
                            running.left = true;
                        }
                        for grid in tab.grids() {
                            grid.update(cx, ResultGrid::switched);
                        }
                        if let Some(ObjectTab {
                            view: Shown::Table(view),
                            ..
                        }) = &tab.object
                        {
                            view.update(cx, TableView::let_go);
                        }
                    }
                    // Tries at the connection before would take this one's place.
                    shell.moving.lost = None;
                    shell.moving.forget();
                    shell.txn.ended();
                    shell.link = Self::connect(target, credentials, label, id, cx);
                    shell.explorer.update(cx, Explorer::clear);
                    // What was read of the database left says nothing of
                    // this one, whether or not its own can be read.
                    shell.group_suggestion = None;
                    shell.misfit = None;
                    shell.origins.clear();
                    shell.place_questions(cx);
                    let none_yet = Source {
                        catalog: Arc::default(),
                        ..shell.source.clone()
                    };
                    shell.complete_from(none_yet, cx);
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }
}

/// Notes the saved connection `id` was opened, and on what version, so the
/// Connections window lists it first and says what it runs.
pub(super) fn record_opened(id: i64, connection: &Connection, cx: &App) {
    let version = connection.version().to_string();
    let token = connection.token_changes();
    cx.global::<Local>().send(move |store| {
        // Only the list's order and its version line depend on it.
        store.connection_opened(id, &version).ok();
        if let Some(changes) = token {
            let kept = if changes { "changes" } else { "reads" };
            let done = store.set_setting(&crate::db::token_key(id), kept);
            store.noted(done);
        }
    });
}
