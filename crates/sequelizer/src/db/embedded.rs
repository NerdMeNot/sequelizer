//! The databases this program reads itself, and quitting while they are
//! open.
//!
//! As the program ends, the engine's own code is taken down with it; a
//! thread still inside it then would crash the app on its way out. So who
//! is inside is kept here, one state for the program, since the program's
//! end is what it is about: on quitting, what runs is stopped and each
//! session closes its file, whoever still holds a handle to it.

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::Thread;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

/// How long closing the files may take as the app quits. What isn't in its
/// place in a file by then is beside it, and put there on the next open.
const CLOSING: Duration = Duration::from_secs(2);

/// How often what runs is told to stop again: work of several statements
/// may have been between two of them.
const AGAIN: Duration = Duration::from_millis(50);

/// Stops what an engine inside this program runs, from any thread.
#[derive(Debug, Clone)]
pub enum Canceller {
    Lake(sequelizer_lake::Canceller),
    Sqlite(sequelizer_sqlite::Canceller),
    /// On a server, asked from a thread here as a file is.
    Turso(sequelizer_turso::Canceller),
    MySql(sequelizer_mysql::Canceller),
}

impl Canceller {
    pub fn cancel(&self) {
        match self {
            Self::Lake(canceller) => canceller.cancel(),
            Self::Sqlite(canceller) => canceller.cancel(),
            Self::Turso(canceller) => canceller.cancel(),
            Self::MySql(canceller) => canceller.cancel(),
        }
    }
}

static SESSIONS: Sessions = Sessions::new();

struct Sessions {
    now: Mutex<Now>,
    closed: Condvar,
}

struct Now {
    next: u64,
    open: BTreeMap<u64, Open>,
    quitting: bool,
}

struct Open {
    thread: Thread,
    /// Stops what it runs, once it has opened something.
    stop: Option<Canceller>,
}

impl Sessions {
    const fn new() -> Self {
        Self {
            now: Mutex::new(Now {
                next: 0,
                open: BTreeMap::new(),
                quitting: false,
            }),
            closed: Condvar::new(),
        }
    }

    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// From now on no session takes anything more to do, and what each
    /// runs is stopped.
    fn stop(&self) {
        let mut now = self.now();
        now.quitting = true;
        for open in now.open.values() {
            if let Some(stop) = &open.stop {
                stop.cancel();
            }
            open.thread.unpark();
        }
    }

    /// Stops every session, and waits up to `limit` for them to close.
    fn end(&self, limit: Duration) {
        let started = Instant::now();
        while started.elapsed() < limit {
            self.stop();
            let waited = self
                .closed
                .wait_timeout_while(self.now(), AGAIN, |now| !now.open.is_empty());
            let (now, _) = waited.unwrap_or_else(PoisonError::into_inner);
            if now.open.is_empty() {
                return;
            }
        }
    }
}

/// One thread's session with an engine inside this program: made before it
/// opens anything and dropped after it closed it.
pub struct Session {
    of: &'static Sessions,
    id: u64,
}

impl Session {
    pub fn new() -> Self {
        Self::of(&SESSIONS)
    }

    fn of(of: &'static Sessions) -> Self {
        let mut now = of.now();
        now.next += 1;
        let id = now.next;
        let open = Open {
            thread: std::thread::current(),
            stop: None,
        };
        now.open.insert(id, open);
        drop(now);
        Self { of, id }
    }

    /// How what it runs from now on is stopped.
    pub fn stopped_by(&self, stop: Canceller) {
        if let Some(open) = self.of.now().open.get_mut(&self.id) {
            open.stop = Some(stop);
        }
    }

    /// The next thing to do; nothing once nobody can ask, or once the app
    /// is quitting.
    pub fn next<T>(&self, queue: &mut mpsc::Receiver<T>) -> Option<T> {
        let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
        let mut cx = Context::from_waker(&waker);
        loop {
            if self.of.now().quitting {
                return None;
            }
            match queue.poll_recv(&mut cx) {
                Poll::Ready(next) => return next,
                Poll::Pending => std::thread::park(),
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.of.now().open.remove(&self.id);
        self.of.closed.notify_all();
    }
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// The app is quitting: stops every session now, and gives back what waits
/// for their files to close, for once the windows are gone.
pub fn quit() -> impl Future<Output = ()> + use<> {
    SESSIONS.stop();
    // It blocks, as nothing is drawn any more: a future that waited would
    // be given up on sooner than a file may take to close.
    async { SESSIONS.end(CLOSING) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(60);

    #[test]
    fn quitting_closes_a_session_whose_handle_is_still_held() {
        static ALL: Sessions = Sessions::new();
        let (ask, mut asked) = mpsc::channel(1);
        let (did, done) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let session = Session::of(&ALL);
            while let Some(what) = session.next(&mut asked) {
                did.send(what).unwrap();
            }
        });
        ask.blocking_send("one").unwrap();
        assert_eq!(done.recv(), Ok("one"));
        ALL.end(LONG);
        assert!(ALL.now().open.is_empty());
        // Its thread is over, and does nothing more.
        assert!(done.recv().is_err());
        assert!(ask.blocking_send("two").is_err());
    }

    #[test]
    fn a_session_that_does_not_stop_is_waited_for_only_so_long() {
        static ALL: Sessions = Sessions::new();
        let session = Session::of(&ALL);
        ALL.end(AGAIN * 2);
        assert_eq!(ALL.now().open.len(), 1);
        drop(session);
        let started = Instant::now();
        ALL.end(LONG);
        assert!(started.elapsed() < LONG);
    }
}
