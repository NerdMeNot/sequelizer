//! Other AI apps (Claude Code, Codex, Cursor) asking through Sequelizer.
//!
//! The other app starts this same program as `sequelizer mcp`
//! ([`helper`]), which speaks the Model Context Protocol with it
//! (`sequelizer-mcp`) and passes what needs a database to the open app,
//! over a socket only this person can use ([`socket`]). The open app
//! answers ([`answer`]), one question at a time, in the order they come.
//!
//! It listens only while AI is on and the person turned this on in
//! Settings; turned off, every line and database connection of it ends at
//! once. What is shared is read from the store at each question, never
//! remembered here.

mod answer;
#[cfg(unix)]
pub mod helper;
#[cfg(unix)]
mod socket;

use std::path::PathBuf;
use std::time::Duration;

use gpui::{App, AsyncApp, BorrowAppContext as _, SharedString, Task};
use sequelizer_mcp::Said;
use sequelizer_mcp::wire::Request;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;

use crate::ai_switch::{self, Switches};
use crate::io::Io;
use answer::Readers;

/// How long a database connection opened for other apps waits for their
/// next question before it is closed.
const IDLE: Duration = Duration::from_mins(1);

/// What the socket hears.
#[derive(Debug)]
enum Event {
    /// An app connected, or went.
    Came(Box<str>),
    Left(Box<str>),
    /// A tool is asked for; the answer goes back where it came from.
    Asked(Request, oneshot::Sender<Said>),
    /// Nothing can be heard.
    Deaf(String),
    /// A while since question number this.
    Idle(u64),
}

/// Who is connected, as Settings shows it.
#[derive(Default)]
pub struct Outside {
    listening: Option<Listening>,
    /// One for each line kept open: an app used in two places is twice.
    connected: Vec<Box<str>>,
    /// Why it can't be listened to.
    trouble: Option<SharedString>,
}

impl gpui::Global for Outside {}

/// Ends with it: the socket's task, and the answering with the database
/// connections it holds.
struct Listening {
    socket: Option<tokio::task::AbortHandle>,
    _answering: Task<()>,
}

impl Drop for Listening {
    fn drop(&mut self) {
        if let Some(socket) = &self.socket {
            socket.abort();
        }
    }
}

impl Outside {
    /// The apps connected, each named once.
    pub fn apps(&self) -> Vec<&str> {
        let mut apps: Vec<&str> = self.connected.iter().map(AsRef::as_ref).collect();
        apps.sort_unstable();
        apps.dedup();
        apps
    }

    pub const fn trouble(&self) -> Option<&SharedString> {
        self.trouble.as_ref()
    }
}

/// Where the helper finds the open app: beside Sequelizer's own file.
fn socket_path() -> Option<PathBuf> {
    Some(crate::local::default_path()?.with_extension("sock"))
}

/// Listens whenever the switches say so, from now on.
pub fn start(cx: &mut App) {
    cx.set_global(Outside::default());
    cx.observe_global::<Switches>(follow).detach();
}

/// Stops listening: the app is quitting.
pub fn stop(cx: &mut App) {
    cx.set_global(Outside::default());
}

fn follow(cx: &mut App) {
    let wanted = ai_switch::read(cx).is_some_and(sequelizer_engine::AiSwitches::answers_outside);
    if wanted == cx.global::<Outside>().listening.is_some() {
        return;
    }
    let listening = wanted.then(|| listen(cx));
    cx.set_global(Outside {
        listening,
        ..Outside::default()
    });
}

fn listen(cx: &App) -> Listening {
    let (events, heard) = unbounded_channel();
    Listening {
        socket: open_socket(&events, cx),
        _answering: cx.spawn(async move |cx| answering(heard, events, cx).await),
    }
}

#[cfg(unix)]
fn open_socket(events: &UnboundedSender<Event>, cx: &App) -> Option<tokio::task::AbortHandle> {
    let path = socket_path()?;
    // Another end of the same queue.
    let events = events.clone();
    let listening = cx.global::<Io>().spawn(async move {
        if let Err(why) = socket::listen(&path, &events).await {
            // The app is quitting: nobody to tell.
            events.send(Event::Deaf(why.to_string())).ok();
        }
    });
    Some(listening.abort_handle())
}

#[cfg(not(unix))]
fn open_socket(events: &UnboundedSender<Event>, _: &App) -> Option<tokio::task::AbortHandle> {
    let why = "it works on a Mac only, for now".to_owned();
    events.send(Event::Deaf(why)).ok();
    None
}

/// Takes what the socket hears, one thing at a time: two questions never
/// run at once, whoever asks them.
async fn answering(
    mut heard: UnboundedReceiver<Event>,
    events: UnboundedSender<Event>,
    cx: &AsyncApp,
) {
    let mut readers = Readers::default();
    while let Some(event) = heard.recv().await {
        match event {
            Event::Came(app) => note(cx, |outside| outside.connected.push(app)),
            Event::Left(app) => note(cx, |outside| {
                if let Some(at) = outside.connected.iter().position(|one| *one == app) {
                    outside.connected.swap_remove(at);
                }
            }),
            Event::Deaf(why) => note(cx, |outside| outside.trouble = Some(why.into())),
            // Whoever asked has given up on it, or gone.
            Event::Asked(_, reply) if reply.is_closed() => {}
            Event::Asked(request, reply) => {
                let said = answer::answer(&request, &mut readers, cx).await;
                // They may have gone meanwhile; it was asked all the same.
                reply.send(said).ok();
                // What was asked is read again where it is shown.
                note(cx, |_| ());
                let (events, now) = (events.clone(), readers.used());
                let waiting = cx.background_executor().timer(IDLE);
                cx.background_executor()
                    .spawn(async move {
                        waiting.await;
                        // Turned off meanwhile: they are closed already.
                        events.send(Event::Idle(now)).ok();
                    })
                    .detach();
            }
            Event::Idle(then) => readers.rest(then),
        }
    }
}

fn note(cx: &AsyncApp, change: impl FnOnce(&mut Outside)) {
    cx.update(|cx| cx.update_global::<Outside, _>(|outside, _| change(outside)));
}
