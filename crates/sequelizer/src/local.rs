//! Sequelizer's own file (history, audit log, saved connections, cached
//! catalogs) on a thread of its own.
//!
//! SQLite calls block, so they never run on the UI thread, nor inside the
//! tokio runtime where they would stall every connection. One thread owns
//! the `Store`; views send it jobs and, when they need an answer, await
//! it. On quit the queue is drained before the thread ends, so the last
//! history entry is never lost.

use std::future::Future;
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Instant;

use sequelizer_store::Store;
use tokio::sync::oneshot;

type Job = Box<dyn FnOnce(&mut Store) + Send>;

#[derive(Debug)]
pub struct Local {
    jobs: Option<mpsc::Sender<Job>>,
    thread: Option<JoinHandle<()>>,
}

impl gpui::Global for Local {}

/// Where the file lives: `SEQUELIZER_STORE` if set, otherwise
/// `~/Library/Application Support/Sequelizer/sequelizer.db`.
pub fn default_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("SEQUELIZER_STORE") {
        return Some(path.into());
    }
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Application Support/Sequelizer/sequelizer.db"))
}

impl Local {
    /// Starts the thread, which opens the file (`None`: in memory, for
    /// tests). Returns at once; opening happens on the thread. If the file
    /// cannot be opened, the reason goes to stderr and every job is
    /// dropped: the app still works, without history.
    pub fn start(path: Option<PathBuf>) -> std::io::Result<Self> {
        let (jobs, queue) = mpsc::channel::<Job>();
        let thread = std::thread::Builder::new()
            .name("sequelizer-store".into())
            .spawn(move || {
                let opened = match &path {
                    Some(path) => path
                        .parent()
                        .map_or(Ok(()), std::fs::create_dir_all)
                        .map_err(|error| error.to_string())
                        .and_then(|()| Store::open(path).map_err(|error| error.to_string())),
                    None => Store::open_in_memory().map_err(|error| error.to_string()),
                };
                let mut store = match opened {
                    Ok(store) => store,
                    Err(error) => {
                        let note = format!(
                            "Sequelizer could not open its own file, so history is off: {error}\n"
                        );
                        std::io::Write::write_all(&mut std::io::stderr(), note.as_bytes()).ok();
                        return;
                    }
                };
                // Ends when every sender is gone, after the queue is empty.
                for job in queue {
                    job(&mut store);
                }
            })?;
        Ok(Self {
            jobs: Some(jobs),
            thread: Some(thread),
        })
    }

    /// Runs `job` on the store's thread, not waiting for it.
    pub fn send(&self, job: impl FnOnce(&mut Store) + Send + 'static) {
        if let Some(jobs) = &self.jobs {
            // A closed queue means history is off; the job is dropped.
            jobs.send(Box::new(job)).ok();
        }
    }

    /// Runs `job` on the store's thread; the future gives its result, or
    /// `None` if the store is not available.
    pub fn ask<T, F>(&self, job: F) -> impl Future<Output = Option<T>> + use<T, F>
    where
        T: Send + 'static,
        F: FnOnce(&mut Store) -> T + Send + 'static,
    {
        let (reply, answer) = oneshot::channel();
        self.send(move |store| {
            // The asker may have gone away; then nobody needs the answer.
            reply.send(job(store)).ok();
        });
        async move { answer.await.ok() }
    }

    /// Finishes the queued jobs and ends the thread. Later calls do nothing.
    pub fn stop(&mut self) {
        drop(self.jobs.take());
        if let Some(thread) = self.thread.take() {
            // A panic on the store thread has already been reported.
            thread.join().ok();
        }
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        self.stop();
    }
}

/// When the newest read taken in was made, on the store's thread. Two reads
/// may be answered at once and reach a view in either order: the older one
/// must never take the newer one's place.
#[derive(Debug, Default)]
pub struct Newest(Option<Instant>);

impl Newest {
    /// Whether a read made `at` is to be taken in: nothing newer has been.
    pub fn takes(&mut self, at: Instant) -> bool {
        let is_newest = self.0.is_none_or(|newest| at >= newest);
        if is_newest {
            self.0 = Some(at);
        }
        is_newest
    }
}

#[cfg(test)]
mod tests {
    use sequelizer_store::{Actor, Ran, Scope};

    use std::future::Future;

    use super::{Local, Newest};

    #[test]
    fn an_older_read_never_replaces_a_newer_one() {
        let first = std::time::Instant::now();
        let second = first + std::time::Duration::from_millis(1);
        let mut newest = Newest::default();
        assert!(newest.takes(second));
        assert!(!newest.takes(first), "it came late");
        assert!(newest.takes(second), "read at the same moment");
    }

    #[test]
    fn queued_writes_are_kept_when_stopping() {
        let path = std::env::temp_dir().join(format!("sequelizer-local-{}.db", std::process::id()));
        let scope = Scope {
            connection: "c",
            database: "d",
        };
        {
            let mut local = Local::start(Some(path.clone())).unwrap();
            for i in 0..50 {
                local.send(move |store| {
                    let sql = format!("SELECT {i}");
                    store
                        .record(&Ran {
                            scope,
                            sql: &sql,
                            actor: Actor::Person,
                            duration_ms: 1,
                            rows: Some(1),
                            error: None,
                        })
                        .unwrap();
                });
            }
            local.stop();
        }
        let store = sequelizer_store::Store::open(&path).unwrap();
        assert_eq!(store.history(scope, None, 100).unwrap().len(), 50);
        for suffix in ["", "-wal", "-shm"] {
            let mut file = path.clone().into_os_string();
            file.push(suffix);
            std::fs::remove_file(file).ok();
        }
    }

    #[test]
    fn answers_come_back_and_a_missing_store_answers_none() {
        let local = Local::start(None).unwrap();
        let answer = local.ask(|_| 42);
        assert_eq!(block_on(answer), Some(42));

        // A path that cannot be a file: the store is off, answers are None.
        let off = Local::start(Some("/dev/null/nope.db".into())).unwrap();
        assert_eq!(block_on(off.ask(|_| 1)), None);
    }

    fn block_on<T>(future: impl Future<Output = T>) -> T {
        let mut future = std::pin::pin!(future);
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        loop {
            if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut context) {
                return value;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}
