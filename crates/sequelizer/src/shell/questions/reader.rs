//! The session questions and dashboards are read through: one of their
//! own, as the window's login, read-only, opened when the first answer is
//! asked for. Never the window's, which holds the person's transaction
//! and their results' cursor.

use std::rc::{Rc, Weak};

use gpui::{AppContext as _, AsyncApp, Context, SharedString, Task, WeakEntity};
use sequelizer_engine::question::Blank;
use sequelizer_engine::result::{Page, ResultColumn};
use sequelizer_store::SavedConnection;
use tokio::sync::oneshot;

use super::sheet::{Value, value_said};
use super::today;
use crate::db::Connection;
use crate::io::Io;
use crate::windows;

/// The most rows an answer keeps: more than any chart draws.
pub(in crate::shell) const MOST: u32 = 2_000;
/// The most a person can ask an answer to keep; past it, Query goes
/// through the rows without holding them.
pub(in crate::shell) const MOST_ASKED: u32 = 10_000;

/// The letters of the first of several values that a pill says.
const FIRST: usize = 14;

type Opened = Result<Connection, SharedString>;

/// Where the session stands.
#[derive(Default)]
enum State {
    #[default]
    Closed,
    /// Being opened, and who waits for it. Going on to another connection
    /// drops the opening, so a late one never stands in for the next.
    Opening {
        waiting: Vec<oneshot::Sender<Opened>>,
        _task: Task<()>,
    },
    Open(Box<Connection>),
}

#[derive(Default)]
pub(in crate::shell) struct Reader {
    /// The window's connection, whose login and secrets this one takes.
    like: Option<(Connection, Option<SavedConnection>)>,
    state: State,
    /// What the values people picked are called: a filter's list source,
    /// a value of it and its name. Only what was picked, so it stays small.
    names: Vec<(Box<str>, Box<str>, Box<str>)>,
    /// The reads going on: each holds its own until it is over, or until
    /// whoever asked let it go.
    going: Vec<Weak<()>>,
}

/// Why nothing is read while the window isn't connected.
pub(in crate::shell) const OFFLINE: &str = "It is read once you\u{2019}re connected.";

impl Reader {
    /// The window is on this connection: on another than before, the
    /// session is opened afresh when next asked for. Only renamed, what is
    /// being read goes on.
    pub(in crate::shell) fn set_like(
        &mut self,
        connection: Connection,
        saved: Option<SavedConnection>,
    ) {
        let same = self.window().is_some_and(|own| own.is(&connection));
        self.like = Some((connection, saved));
        if same {
            return;
        }
        self.state = State::Closed;
        // Another environment may call them otherwise.
        self.names.clear();
    }

    /// The window is on no connection for now: nothing is read through the
    /// one it left.
    pub(in crate::shell) fn let_go(&mut self) {
        self.like = None;
        self.state = State::Closed;
        self.names.clear();
    }

    /// The dialect of what it reads, once there is a connection.
    pub(super) fn dialect(&self) -> Option<sequelizer_engine::Dialect> {
        let (connection, _) = self.like.as_ref()?;
        Some(connection.capabilities().dialect)
    }

    /// The window is on an environment known not to be protected, where a
    /// small answer may be read as it comes into view.
    pub(in crate::shell) fn is_unprotected(&self) -> bool {
        let saved = self.like.as_ref().and_then(|(_, saved)| saved.as_ref());
        saved.is_some_and(|saved| !saved.environment.is_protected())
    }

    /// `value` of the list from `source` is called this.
    pub(in crate::shell) fn note_name(&mut self, source: &str, value: &str, called: &str) {
        if self.name_of(source, value).is_none() {
            self.names
                .push((source.into(), value.into(), called.into()));
        }
    }

    /// What `value` of the list from `source` is called, where it was
    /// picked by its name.
    pub(in crate::shell) fn name_of(&self, source: &str, value: &str) -> Option<&str> {
        let mut names = self.names.iter();
        let found = names.find(|(of, known, _)| **of == *source && **known == *value)?;
        Some(&found.2)
    }

    /// What a filter's pill says it holds, by the names its values have.
    pub(in crate::shell) fn said(&self, blank: &Blank, value: &Value) -> String {
        let Some(source) = &blank.from else {
            return value_said(blank, value, today());
        };
        let named = |values: &[Box<str>]| -> Vec<Box<str>> {
            let names = values
                .iter()
                .map(|value| self.name_of(source, value).unwrap_or(value));
            // Of several, the first is cut so how many more is still seen.
            names
                .map(|name| match name.char_indices().nth(FIRST) {
                    Some((at, _)) if values.len() > 1 => {
                        let kept = name.get(..at).unwrap_or(name).trim_end();
                        format!("{kept}\u{2026}").into()
                    }
                    _ => name.into(),
                })
                .collect()
        };
        match value {
            Value::Many(values) => value_said(blank, &Value::Many(named(values)), today()),
            Value::AllBut(values) => value_said(blank, &Value::AllBut(named(values)), today()),
            _ => value_said(blank, value, today()),
        }
    }

    /// What is being read isn't wanted any more: the server stops working
    /// on it, and what is asked next waits until it has. Left alone where
    /// someone else is reading too.
    pub(in crate::shell) fn stop(&mut self, cx: &Context<Self>) {
        self.going.retain(|read| read.strong_count() > 0);
        if self.going.len() != 1 || !matches!(self.state, State::Open(_)) {
            return;
        }
        let State::Open(session) = std::mem::take(&mut self.state) else {
            return;
        };
        let stopped = session.cancel(cx.global::<Io>());
        let stopping = cx.spawn(async move |reader, cx| {
            // One that couldn't be stopped ends by itself.
            stopped.await.ok();
            reader
                .update(cx, |reader, _| reader.opened(&Ok(*session)))
                // The window closed meanwhile.
                .ok();
        });
        self.state = State::Opening {
            waiting: Vec::new(),
            _task: stopping,
        };
    }

    /// The session is open, or couldn't be: whoever waits for it is told.
    fn opened(&mut self, opened: &Opened) {
        let state = opened.as_ref().map_or(State::Closed, |connection| {
            State::Open(Box::new(Connection::clone(connection)))
        });
        if let State::Opening { waiting, .. } = std::mem::replace(&mut self.state, state) {
            for one in waiting {
                // Whoever asked may have looked away.
                one.send(opened.clone()).ok();
            }
        }
    }

    /// Lets the session go: nobody is reading for now.
    pub(in crate::shell) fn close(&mut self) {
        if matches!(self.state, State::Open(_)) {
            self.state = State::Closed;
        }
    }

    /// The window's own connection, for what its statistics say.
    pub(in crate::shell) fn window(&self) -> Option<&Connection> {
        self.like.as_ref().map(|(connection, _)| connection)
    }

    /// The session, opened if it isn't: everyone who asks meanwhile waits
    /// for the same one.
    fn session(&mut self, cx: &mut Context<Self>) -> Result<Connection, Waiting> {
        let (send, receive) = oneshot::channel();
        match &mut self.state {
            // A handle on the session's queue.
            State::Open(connection) => return Ok(Connection::clone(connection)),
            State::Opening { waiting, .. } => {
                waiting.push(send);
                return Err(Waiting(receive));
            }
            State::Closed => {}
        }
        let Some((connection, _)) = &self.like else {
            // Nobody waits longer than the sender lives.
            return Err(Waiting(receive));
        };
        let (target, credentials) = connection.another();
        let target = windows::prepared(target, cx);
        let opening = cx.spawn(async move |reader, cx| {
            let target = target.await;
            let opened = cx
                .update(|cx| Connection::open(cx.global::<Io>(), target, credentials))
                .await
                .map_err(|error| SharedString::from(error.to_string()));
            reader
                .update(cx, |reader, _| reader.opened(&opened))
                // The window closed meanwhile.
                .ok();
        });
        self.state = State::Opening {
            waiting: vec![send],
            _task: opening,
        };
        Err(Waiting(receive))
    }

    /// The session, once it is open.
    pub(in crate::shell) async fn open(
        reader: &WeakEntity<Self>,
        cx: &mut AsyncApp,
    ) -> Result<Connection, SharedString> {
        let gone = || SharedString::from("The connection is closed.");
        if !reader
            .read_with(cx, |reader, _| reader.like.is_some())
            .unwrap_or_default()
        {
            return Err(OFFLINE.into());
        }
        match reader.update(cx, Self::session).map_err(|_| gone())? {
            Ok(session) if session.has_ended() => {
                // Ended while nobody was reading: opened again, once.
                let afresh = reader.update(cx, |reader, cx| {
                    reader.state = State::Closed;
                    reader.session(cx)
                });
                match afresh.map_err(|_| gone())? {
                    Ok(session) => Ok(session),
                    Err(waiting) => waiting.0.await.map_err(|_| gone())?,
                }
            }
            Ok(session) => Ok(session),
            Err(waiting) => waiting.0.await.map_err(|_| gone())?,
        }
    }

    /// `sql`'s first rows, one past `most` so a cut answer is known for
    /// one. A session found closed is opened again, once.
    pub(in crate::shell) async fn read(
        reader: &WeakEntity<Self>,
        sql: &str,
        most: u32,
        cx: &mut AsyncApp,
    ) -> Result<(Box<[ResultColumn]>, Page), SharedString> {
        let session = Self::open(reader, cx).await?;
        let going = Rc::new(());
        reader
            .update(cx, |reader, _| {
                reader.going.retain(|read| read.strong_count() > 0);
                reader.going.push(Rc::downgrade(&going));
            })
            // The window closed meanwhile.
            .ok();
        let read = session.read_only_rows(sql, most + 1).await;
        drop(going);
        if read.is_err() && session.has_ended() {
            reader
                .update(cx, |reader, _| reader.state = State::Closed)
                // The window closed meanwhile.
                .ok();
        }
        read.map_err(|error| error.to_string().into())
    }
}

/// The session's opening, waited for.
struct Waiting(oneshot::Receiver<Opened>);

/// The reader, for a window.
pub(in crate::shell) fn reader(cx: &mut gpui::App) -> gpui::Entity<Reader> {
    cx.new(|_| Reader::default())
}
