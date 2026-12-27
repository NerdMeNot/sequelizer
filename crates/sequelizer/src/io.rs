//! The one thread where database IO runs.
//!
//! GPUI has its own executors; the database drivers are written for tokio.
//! Rather than a tokio thread pool, the app runs one current-thread tokio
//! runtime on one OS thread: every connection's socket, timer and cancel
//! request is driven there, and none of it can block the UI. Views hand
//! work over with [`Io::spawn`] and await the returned handle on GPUI's
//! side; a tokio `JoinHandle` can be awaited from any executor.
//!
//! On quit, [`Io::stop`] gives open connections a short grace period to
//! close politely (PostgreSQL then logs a clean disconnect), then drops
//! whatever is left and joins the thread.

use std::future::Future;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use sequelizer_net::helper::Helpers;
use tokio::runtime::{Builder, Handle};
use tokio::sync::oneshot;

/// How long quitting waits for connections to close.
pub const QUIT_GRACE: Duration = Duration::from_millis(250);

/// Tasks of the thread's own, which last as long as it does.
const OWN: usize = 1;

/// The IO thread. Held by the app as a GPUI global.
#[derive(Debug)]
pub struct Io {
    handle: Handle,
    /// The programs that open a way to a server, shared by the connections
    /// that need the same one.
    helpers: Helpers,
    /// Tells the thread to stop, with how long to wait for open tasks.
    stop: Option<oneshot::Sender<Duration>>,
    thread: Option<JoinHandle<()>>,
}

impl gpui::Global for Io {}

impl Io {
    /// Starts the thread. Nothing runs on it until work is spawned: an idle
    /// runtime parks on the OS and costs no CPU.
    pub fn start() -> std::io::Result<Self> {
        let runtime = Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()?;
        // A handle is a cheap reference to the runtime, kept for spawning.
        let handle = runtime.handle().clone();
        let (helpers, knowing_them) = Helpers::new();
        handle.spawn(knowing_them);
        let (stop, stopped) = oneshot::channel::<Duration>();
        let thread = std::thread::Builder::new()
            .name("sequelizer-io".into())
            .spawn(move || {
                // Drives every spawned task until asked to stop. A dropped
                // sender (the app went away without stopping) means no grace.
                let grace = runtime.block_on(async { stopped.await.unwrap_or(Duration::ZERO) });
                runtime.block_on(async {
                    let deadline = Instant::now() + grace;
                    while Handle::current().metrics().num_alive_tasks() > OWN
                        && Instant::now() < deadline
                    {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                });
                // Dropping the runtime drops the tasks still alive.
                drop(runtime);
            })?;
        Ok(Self {
            handle,
            helpers,
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    /// The programs that open a way to a server and run already.
    pub const fn helpers(&self) -> &Helpers {
        &self.helpers
    }

    /// Runs `work` on the IO thread. Await the handle from anywhere; drop it
    /// to let the work finish unobserved.
    pub fn spawn<F>(&self, work: F) -> tokio::task::JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.handle.spawn(work)
    }

    /// Runs blocking `work` (the Keychain, a file) on the IO runtime's
    /// blocking pool. Callable from any thread, the UI's included: tokio's
    /// free `spawn_blocking` panics outside the runtime.
    pub fn blocking<F, T>(&self, work: F) -> tokio::task::JoinHandle<T>
    where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        self.handle.spawn_blocking(work)
    }

    /// Stops the thread: waits up to `grace` for tasks to finish, then drops
    /// the rest and joins it. Later calls do nothing.
    pub fn stop(&mut self, grace: Duration) {
        if let Some(stop) = self.stop.take() {
            // The thread may already be gone; then there is nothing to stop.
            stop.send(grace).ok();
        }
        if let Some(thread) = self.thread.take() {
            // A panic on the IO thread has already been reported by the hook.
            thread.join().ok();
        }
    }
}

impl Drop for Io {
    fn drop(&mut self) {
        self.stop(Duration::ZERO);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use super::Io;

    #[test]
    fn work_runs_on_its_own_thread_with_timers() {
        let io = Io::start().unwrap();
        let (sent, got) = mpsc::channel();
        drop(io.spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            sent.send(std::thread::current().name().map(str::to_owned))
                .unwrap();
        }));
        let name = got.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(name.as_deref(), Some("sequelizer-io"));
    }

    #[test]
    fn stopping_lets_short_work_finish_and_drops_the_rest() {
        let mut io = Io::start().unwrap();
        let (sent, got) = mpsc::channel();
        drop(io.spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            sent.send("finished").unwrap();
        }));
        // Never ends by itself: must not hold up quitting past the grace.
        drop(io.spawn(std::future::pending::<()>()));
        let started = Instant::now();
        io.stop(Duration::from_millis(300));
        let took = started.elapsed();
        assert_eq!(got.try_recv(), Ok("finished"));
        assert!(
            took >= Duration::from_millis(20) && took < Duration::from_secs(2),
            "{took:?}"
        );
    }

    #[test]
    fn blocking_work_starts_from_a_thread_outside_the_runtime() {
        // This test's thread has no runtime, as the UI thread hasn't: tokio's
        // free spawn_blocking panicked here when a provider's key was kept.
        let io = Io::start().unwrap();
        let (sent, got) = mpsc::channel();
        drop(io.blocking(move || sent.send(42).unwrap()));
        assert_eq!(got.recv_timeout(Duration::from_secs(5)), Ok(42));
    }

    #[test]
    fn stopping_with_nothing_running_is_immediate() {
        let mut io = Io::start().unwrap();
        let started = Instant::now();
        io.stop(Duration::from_secs(5));
        assert!(started.elapsed() < Duration::from_millis(500));
        // A second stop does nothing.
        io.stop(Duration::from_secs(5));
    }
}
