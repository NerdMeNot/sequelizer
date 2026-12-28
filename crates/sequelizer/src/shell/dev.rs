//! What a developer's run presses by itself (`SEQUELIZER_DEV_…`), to look
//! at a screen without hands.

use std::time::SystemTime;

use gpui::{App, Context, Entity, Window};
use sequelizer_engine::plan::Explain;
use sequelizer_engine::{Engine, Surface};
use sequelizer_pg::Tls;
use sequelizer_store::{Environment, Scope};

use super::assistant::Place;
use super::history::{HistoryList, HistoryPreview};
use super::saved::SavedList;
use super::{Panel, Shell, optimise};
use crate::db::{Password, Target};
use crate::local::Local;

impl Shell {
    /// What the development switches do as soon as a window is connected,
    /// whichever way it was. Never in normal use.
    pub(super) fn dev_connected(&mut self, cx: &mut Context<Self>) {
        self.dev_run("SEQUELIZER_DEV_RUN", cx);
        // `SEQUELIZER_DEV_CARD=1`: the status bar's connection card.
        if crate::switches::var_os("SEQUELIZER_DEV_CARD").is_some() && self.moving.card.is_none() {
            self.toggle_card(cx);
        }
    }

    /// `SEQUELIZER_DEV_RUN`: a statement put in the active tab's editor
    /// and run at once, the way Cmd-Enter would, for the grid bench and for
    /// trying results without typing. `SEQUELIZER_DEV_RUN2`: once that
    /// finishes, a second tab runs this one on the same connection.
    pub(super) fn dev_run(&self, variable: &str, cx: &mut Context<Self>) {
        let (Some(_), Some(tab), Ok(sql)) = (
            self.link.connection(),
            self.active_tab(),
            crate::switches::var(variable),
        ) else {
            return;
        };
        // `SEQUELIZER_DEV_RUN_ALL=1` runs every statement, as ⌘⇧↵ does.
        let all = crate::switches::var_os("SEQUELIZER_DEV_RUN_ALL").is_some();
        // `SEQUELIZER_DEV_EXPLAIN=plan|run` plans it instead, as ⌘E or ⌘⇧E.
        let explain = match crate::switches::var("SEQUELIZER_DEV_EXPLAIN").as_deref() {
            Ok("plan") => Some(Explain::Plan),
            Ok("run") => Some(Explain::Run),
            _ => None,
        };
        tab.editor.update(cx, |editor, cx| {
            editor.replace_all(&sql, cx);
            if let Some(how) = explain {
                editor.explain(how, cx);
            } else if all {
                editor.run_all(cx);
            } else {
                editor.run_statement(cx);
            }
        });
    }

    /// `SEQUELIZER_DEV_HISTORY_PICK=<n>` shows the nth entry (from 1) once
    /// History is read; `SEQUELIZER_DEV_HISTORY_PRESS=add|open` then
    /// presses that button.
    pub(super) fn dev_history(
        &self,
        list: &Entity<HistoryList>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(n) = crate::switches::var("SEQUELIZER_DEV_HISTORY_PICK")
            .ok()
            .and_then(|n| n.parse::<usize>().ok())
        else {
            return;
        };
        // Once, on the first read: later reads follow statements run.
        if list.read(cx).reads() != 1
            || !list.update(cx, |list, cx| list.select(n.saturating_sub(1), cx))
        {
            return;
        }
        self.preview_picked(list, window, cx);
        match crate::switches::var("SEQUELIZER_DEV_HISTORY_PRESS").as_deref() {
            Ok("add") => self.preview.update(cx, HistoryPreview::add),
            Ok("open") => self.preview.update(cx, HistoryPreview::open),
            _ => {}
        }
    }

    /// For screenshots, once the Saved list is read:
    /// `SEQUELIZER_DEV_SAVE=<name>` saves the active tab as `name` (`?`
    /// opens the naming box); `SEQUELIZER_DEV_FORGET=1` asks to forget the
    /// newest. For development, never in normal use.
    pub(super) fn dev_saved(
        &mut self,
        list: &Entity<SavedList>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if crate::switches::var_os("SEQUELIZER_DEV_FORGET").is_some() {
            let newest = list.read(cx).entries().first().map(|s| s.id);
            if let Some(id) = newest {
                list.update(cx, |list, cx| list.ask_forget(id, window, cx));
            }
        }
        let Ok(name) = crate::switches::var("SEQUELIZER_DEV_SAVE") else {
            return;
        };
        if name == "?" {
            self.save_tab(true, window, cx);
        } else if let Some(tab) = self.active_tab() {
            // Copied: the editor is read while the list is changed.
            let (number, sql): (u32, Box<str>) =
                (tab.number, tab.editor.read(cx).slice(0..usize::MAX).into());
            list.update(cx, |list, cx| list.save(number, &name, &sql, cx));
        }
    }

    /// `SEQUELIZER_DEV_RUN2`: after the first tab's statement succeeds, a
    /// second tab runs this one on the same connection, which releases the
    /// first tab's rows. For development, never in normal use.
    pub(super) fn dev_second_tab(
        &mut self,
        number: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // `SEQUELIZER_DEV_EXPORT=1`: Export, once the rows are in.
        if crate::switches::var_os("SEQUELIZER_DEV_EXPORT").is_some() && self.exporting.is_none() {
            self.export_rows(window, cx);
        }
        // `SEQUELIZER_DEV_CHART=1`: Chart, beside its rows; `save`: Save as
        // question.
        if let Some(way) = crate::switches::var_os("SEQUELIZER_DEV_CHART") {
            if way == "save" {
                self.save_tab_as_question(window, cx);
            } else {
                self.show_panel(Panel::Chart, cx);
            }
        }
        let first_succeeded = number == 1
            && self.tabs.len() == 1
            && self
                .active_tab()
                .and_then(|tab| tab.last)
                .is_some_and(|last| !last.failed);
        if first_succeeded && crate::switches::var_os("SEQUELIZER_DEV_RUN2").is_some() {
            self.new_tab("", window, cx);
            self.dev_run("SEQUELIZER_DEV_RUN2", cx);
        }
    }

    /// `SEQUELIZER_DEV_REMEMBER=<schema.table>:<note>` adds a line to what
    /// is known of the table, as a person would. The store's jobs run in
    /// order, so the assistant reads it straight after.
    pub(super) fn dev_remember(place: &Place, cx: &App) {
        let Ok(given) = crate::switches::var("SEQUELIZER_DEV_REMEMBER") else {
            return;
        };
        let Some((table, note)) = given.split_once(':') else {
            return;
        };
        let Some((schema, table)) = table.split_once('.') else {
            return;
        };
        let name = sequelizer_context::Name::new(schema, table);
        // Owned by the store's job.
        let ((label, database), note) = (place.knowledge.clone(), note.to_owned());
        cx.global::<Local>().send(move |store| {
            let scope = Scope {
                connection: &label,
                database: &database,
            };
            // Only a development aid: a failed read or write shows as no line.
            let before = store
                .knowledge(scope, Some(&name))
                .ok()
                .flatten()
                .map_or_default(|known| known.text);
            let text = if before.is_empty() {
                format!("## Watch out for\n- {note}")
            } else {
                format!("{before}\n- {note}")
            };
            let write = sequelizer_store::Write {
                text: &text,
                shape: None,
                by_ai: false,
                what: "You added a line",
                at: SystemTime::now(),
            };
            let done = store.write_knowledge(scope, Some(&name), write);
            store.noted(done);
        });
    }

    /// `SEQUELIZER_DEV_EDIT_AI`, once the catalog is read: opening the edit
    /// needs the window, which only drawing has.
    pub(super) fn dev_edit_now(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(instruction) = self.dev_edit.take() {
            cx.defer_in(window, move |shell, window, cx| {
                shell.edit_with_ai(window, cx);
                if let Some((_, edit, _)) = &shell.editing {
                    // A trailing `!` applies the change too.
                    let (words, apply) = instruction
                        .strip_suffix('!')
                        .map_or((instruction.as_str(), false), |words| (words, true));
                    // Empty words just open the bar.
                    if !words.is_empty() {
                        edit.update(cx, |edit, cx| edit.ask(words, apply, cx));
                    }
                }
            });
        }
    }

    /// `SEQUELIZER_DEV_ASK=<question>[||<follow-up>]`: asks once the
    /// catalog is read.
    pub(super) fn dev_ask(&mut self, cx: &mut Context<Self>) {
        if let Ok(instruction) = crate::switches::var("SEQUELIZER_DEV_EDIT_AI")
            && self.editing.is_none()
        {
            self.dev_edit = Some(instruction);
            cx.notify();
        }
        // `SEQUELIZER_DEV_QUESTION=<step>;…` walks Questions (its `dev.rs`).
        if crate::switches::var_os("SEQUELIZER_DEV_QUESTION").is_some() {
            self.surface = Surface::Questions;
            self.load_conversations(cx);
            cx.notify();
        }
        // `SEQUELIZER_DEV_DASHBOARD=<step>;…` walks Dashboards, once
        // Questions' own steps are taken.
        if crate::switches::var_os("SEQUELIZER_DEV_DASHBOARD").is_some() {
            self.surface = Surface::Dashboards;
            cx.notify();
        }
        // `SEQUELIZER_DEV_OPTIMISE=<step>;…` walks Optimise.
        if crate::switches::var_os("SEQUELIZER_DEV_OPTIMISE").is_some() {
            self.surface = Surface::Optimise;
            self.optimise
                .view
                .update(cx, optimise::Optimise::read_if_old);
            cx.notify();
        }
        // `SEQUELIZER_DEV_MONITOR=<step>;…` walks Monitor.
        if crate::switches::var_os("SEQUELIZER_DEV_MONITOR").is_some() {
            self.surface = Surface::Monitor;
            cx.notify();
        }
        // `SEQUELIZER_DEV_LAKE=<step>;…` walks Lake.
        if crate::switches::var_os("SEQUELIZER_DEV_LAKE").is_some() && self.can().snapshots {
            self.surface = Surface::Lake;
            self.lake.view.update(cx, |view, cx| view.look(cx));
            cx.notify();
        }
        // `SEQUELIZER_DEV_CONVERSE=1` shows Converse, as composing or
        // asking below does.
        let shows = [
            "SEQUELIZER_DEV_CONVERSE",
            "SEQUELIZER_DEV_COMPOSE",
            "SEQUELIZER_DEV_ASK",
        ]
        .iter()
        .any(|name| crate::switches::var_os(name).is_some());
        if shows && self.ai_on(cx) {
            self.surface = Surface::Converse;
            self.load_conversations(cx);
            cx.notify();
        }
        // `SEQUELIZER_DEV_COMPOSE=<text>` types into the composer (`\n`
        // a new line), without asking.
        if let Ok(text) = crate::switches::var("SEQUELIZER_DEV_COMPOSE") {
            self.assistant.update(cx, |assistant, cx| {
                assistant.compose(&text.replace("\\n", "\n"), cx);
            });
        }
        let Ok(question) = crate::switches::var("SEQUELIZER_DEV_ASK") else {
            return;
        };
        if self.assistant.read(cx).busy() {
            return;
        }
        // `first||second` asks second as a follow-up once first is answered.
        let (first, then) = question
            .split_once("||")
            .map_or((question.as_str(), None), |(a, b)| (a, Some(b)));
        self.assistant.update(cx, |assistant, cx| {
            assistant.ask(first, cx);
            if let Some(then) = then {
                assistant.queue(then);
            }
        });
    }
}

/// `SEQUELIZER_DEV_PG=host:port:user:database[:tls]`: a connection to open
/// at start, for development. `tls` is `off`, `require` or `verify` (the
/// default). The password is the Keychain's, under the account `dev`;
/// `SEQUELIZER_DEV_PASSWORD` overrides it for one run.
pub fn dev_target() -> Option<(Target, Password)> {
    let spec = crate::switches::var("SEQUELIZER_DEV_PG").ok()?;
    let mut parts = spec.split(':');
    let (host, port, user, database) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    let tls = match parts.next() {
        Some("off") => Tls::Off,
        Some("require") => Tls::Require,
        _ => Tls::VerifyFull,
    };
    let target = Target {
        server: dev_engine(),
        host: host.into(),
        port: port.parse().ok()?,
        user: user.into(),
        database: database.into(),
        lake: None,
        keys: None,
        file: None,
        login: None,
        tls,
        way: None,
        helpers: None,
        trusted_hosts: Box::default(),
        tls_files: crate::db::TlsCopies::default(),
    };
    // SEQUELIZER_DEV_PASSWORD: empty for none; with SEQUELIZER_DEV_REMEMBER
    // set, stored in the Keychain once the server accepts it.
    let password = match crate::switches::var("SEQUELIZER_DEV_PASSWORD") {
        Err(_) => Password::Keychain("dev".into()),
        Ok(p) if p.is_empty() => Password::None,
        Ok(p) if crate::switches::var_os("SEQUELIZER_DEV_REMEMBER").is_some() => {
            Password::Remember {
                account: "dev".into(),
                password: p.into(),
            }
        }
        Ok(p) => Password::Given(p.into()),
    };
    Some((target, password))
}

/// `SEQUELIZER_DEV_ENGINE=mysql|mariadb`: what `SEQUELIZER_DEV_PG` is to,
/// where it isn't PostgreSQL.
pub(super) fn dev_engine() -> Engine {
    crate::switches::var("SEQUELIZER_DEV_ENGINE")
        .ok()
        .and_then(|key| Engine::from_key(&key))
        .unwrap_or(Engine::Postgres)
}

/// `SEQUELIZER_DEV_ENV=<environment>`: marks an unsaved connection, for
/// screenshots. For development, never in normal use.
pub(super) fn dev_environment() -> Option<Environment> {
    crate::switches::var("SEQUELIZER_DEV_ENV")
        .ok()
        .and_then(|name| Environment::starting(&name))
}
