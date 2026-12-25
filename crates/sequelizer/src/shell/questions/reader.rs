//! The session questions and dashboards are read through: one of their
//! own, as the window's login, read-only, opened when the first answer is
//! asked for. Never the window's, which holds the person's transaction
//! and their results' cursor.

use gpui::{AppContext as _, AsyncApp, Context, SharedString, WeakEntity};
use sequelizer_engine::result::{Page, ResultColumn};
use sequelizer_store::SavedConnection;
use tokio::sync::oneshot;

use crate::db::{Connection, Credentials};
use crate::io::Io;
use crate::windows;

/// The most rows an answer keeps: more than any chart draws.
pub(in crate::shell) const MOST: u32 = 2_000;
/// The most a person can ask an answer to keep; past it, Query goes
/// through the rows without holding them.
pub(in crate::shell) const MOST_ASKED: u32 = 10_000;

type Opened = Result<Connection, SharedString>;

/// Where the session stands.
#[derive(Default)]
enum State {
    #[default]
    Closed,
    /// Being opened, and who waits for it.
    Opening(Vec<oneshot::Sender<Opened>>),
    Open(Box<Connection>),
}

#[derive(Default)]
pub(in crate::shell) struct Reader {
    /// The window's connection, whose login and secrets this one takes.
    like: Option<(Connection, Option<SavedConnection>)>,
    state: State,
}

/// Why nothing is read while the window isn't connected.
pub(in crate::shell) const OFFLINE: &str = "It is read once you\u{2019}re connected.";

impl Reader {
    /// The window is on another connection: the session is opened afresh
    /// when next asked for.
    pub(in crate::shell) fn set_like(
        &mut self,
        connection: Connection,
        saved: Option<SavedConnection>,
    ) {
        self.like = Some((connection, saved));
        self.state = State::Closed;
    }

    /// The window is on an environment known not to be protected, where a
    /// small answer may be read as it comes into view.
    pub(super) fn is_unprotected(&self) -> bool {
        let saved = self.like.as_ref().and_then(|(_, saved)| saved.as_ref());
        saved.is_some_and(|saved| !saved.environment.is_protected())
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
            State::Opening(waiting) => {
                waiting.push(send);
                return Err(Waiting(receive));
            }
            State::Closed => {}
        }
        let target = self
            .like
            .as_ref()
            .and_then(|(connection, saved)| {
                let target = match saved {
                    Some(saved) => windows::target_of(saved),
                    None => crate::shell::dev_target()?.0,
                };
                Some((target, Credentials::like(&connection.spare())))
            })
            .map(|(target, credentials)| (windows::prepared(target, cx), credentials));
        let Some((target, credentials)) = target else {
            // Nobody waits longer than the sender lives.
            return Err(Waiting(receive));
        };
        self.state = State::Opening(vec![send]);
        cx.spawn(async move |reader, cx| {
            let target = target.await;
            let opened = cx
                .update(|cx| Connection::open(cx.global::<Io>(), target, credentials))
                .await
                .map_err(|error| SharedString::from(error.to_string()));
            reader
                .update(cx, |reader, _| {
                    let state = opened.as_ref().map_or(State::Closed, |c| {
                        State::Open(Box::new(Connection::clone(c)))
                    });
                    if let State::Opening(waiting) = std::mem::replace(&mut reader.state, state) {
                        for one in waiting {
                            // Whoever asked may have looked away.
                            one.send(opened.clone()).ok();
                        }
                    }
                })
                // The window closed meanwhile.
                .ok();
        })
        .detach();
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
        let read = session.read_only_rows(sql, most + 1).await;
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
