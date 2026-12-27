//! Sequelizer's own file (history, audit log, saved connections, cached
//! catalogs) on a thread of its own.
//!
//! SQLite calls block, so they never run on the UI thread, nor inside the
//! tokio runtime where they would stall every connection. One thread owns
//! the `Store`; views send it jobs and, when they need an answer, await
//! it. On quit the queue is drained before the thread ends, so the last
//! history entry is never lost.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use gpui::{App, BorrowAppContext as _};
use sequelizer_store::Store;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::sync::oneshot;

type Job = Box<dyn FnOnce(&mut Store) + Send>;

#[derive(Debug)]
pub struct Local {
    jobs: Option<mpsc::Sender<Job>>,
    thread: Option<JoinHandle<()>>,
    /// Told why the file couldn't be opened, where it couldn't.
    trouble: Option<oneshot::Receiver<Trouble>>,
    /// Told why a change nobody waited for wasn't kept.
    unkept: Option<UnboundedReceiver<Box<str>>>,
}

/// Why there is no store: held as a global while it is so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// Another copy of the app has the file.
    AnotherCopy,
    /// It can't be opened or read.
    Broken { why: Box<str>, path: PathBuf },
}

impl gpui::Global for Trouble {}

/// Something a person did wasn't kept, and why: held as a global until
/// they have read it.
#[derive(Debug)]
pub struct Unkept(pub Box<str>);

impl gpui::Global for Unkept {}

/// How long another copy is given to end: one quitting closes its
/// connections first, and the person may have opened this one at once.
const ANOTHER: Duration = Duration::from_secs(4);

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
    /// cannot be opened, [`watch`] says why and every job is dropped.
    pub fn start(path: Option<PathBuf>) -> std::io::Result<Self> {
        let (jobs, queue) = mpsc::channel::<Job>();
        let (tell, trouble) = oneshot::channel();
        let (missed, unkept) = unbounded_channel();
        let thread = std::thread::Builder::new()
            .name("sequelizer-store".into())
            .spawn(move || {
                // The lock is held for as long as the store is open.
                let (mut store, _alone) = match open(path.as_deref()) {
                    Ok(opened) => opened,
                    Err(trouble) => {
                        let note = format!("Sequelizer could not open its own file: {trouble:?}\n");
                        std::io::Write::write_all(&mut std::io::stderr(), note.as_bytes()).ok();
                        // The app may be gone already.
                        tell.send(trouble).ok();
                        return;
                    }
                };
                drop(tell);
                // Ends when every sender is gone, after the queue is empty.
                for job in queue {
                    job(&mut store);
                    if let Some(why) = store.take_unkept() {
                        // The app is closing: nobody is left to tell.
                        missed.send(why).ok();
                    }
                }
            })?;
        Ok(Self {
            jobs: Some(jobs),
            thread: Some(thread),
            trouble: Some(trouble),
            unkept: Some(unkept),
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

/// Opens the store at `path`, for this copy of the app alone.
fn open(path: Option<&Path>) -> Result<(Store, Option<std::fs::File>), Trouble> {
    let Some(path) = path else {
        let store = Store::open_in_memory().map_err(|error| broken(&error, Path::new("")))?;
        return Ok((store, None));
    };
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(|error| broken(&error, path))?;
    }
    let mut lock = path.as_os_str().to_owned();
    lock.push(".lock");
    let lock = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock)
        .map_err(|error| broken(&error, path))?;
    let asked = Instant::now();
    loop {
        match lock.try_lock() {
            // A folder on a disk that knows no locks is opened as before.
            Ok(()) | Err(std::fs::TryLockError::Error(_)) => break,
            Err(std::fs::TryLockError::WouldBlock) if asked.elapsed() < ANOTHER => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(std::fs::TryLockError::WouldBlock) => return Err(Trouble::AnotherCopy),
        }
    }
    let store = Store::open(path).map_err(|error| broken(&error, path))?;
    only_mine(path);
    Ok((store, Some(lock)))
}

/// What was run and asked is nobody else's on this Mac. SQLite gives the
/// files beside it the same rights.
fn only_mine(path: &Path) {
    #[cfg(unix)]
    for end in ["", "-wal", "-shm", ".before-upgrade"] {
        use std::os::unix::fs::PermissionsExt as _;
        let mut file = path.as_os_str().to_owned();
        file.push(end);
        // One that isn't there has none; a disk without rights keeps none.
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600)).ok();
    }
    #[cfg(not(unix))]
    let _: &Path = path; // the folder is the person's own there
}

fn broken(why: &dyn std::fmt::Display, path: &Path) -> Trouble {
    Trouble::Broken {
        why: why.to_string().into(),
        path: path.to_owned(),
    }
}

/// Says why the store couldn't be opened, once it couldn't, and why
/// something wasn't kept in it, each time.
pub fn watch(cx: &mut App) {
    let unkept = cx.update_global::<Local, _>(|local, _| local.unkept.take());
    if let Some(mut unkept) = unkept {
        cx.spawn(async move |cx| {
            // Ends with the store's thread.
            while let Some(why) = unkept.recv().await {
                cx.update(|cx| {
                    cx.set_global(Unkept(why));
                    cx.refresh_windows();
                });
            }
        })
        .detach();
    }
    let trouble = cx.update_global::<Local, _>(|local, _| local.trouble.take());
    let Some(trouble) = trouble else { return };
    cx.spawn(async move |cx| {
        // Nothing comes where it opened.
        if let Ok(trouble) = trouble.await {
            cx.update(|cx| {
                cx.set_global(trouble);
                cx.refresh_windows();
            });
        }
    })
    .detach();
}

/// The store opened, and what is saved in it can't be read.
pub fn unreadable(why: &str, cx: &mut App) {
    if let Some(path) = default_path() {
        cx.set_global(broken(&why, &path));
        cx.refresh_windows();
    }
}

/// Opens the store once more, and reads again what comes from it.
pub fn open_again(cx: &mut App) {
    let local = match Local::start(default_path()) {
        Ok(local) => local,
        Err(error) => {
            unreadable(&error.to_string(), cx);
            return;
        }
    };
    if cx.has_global::<Trouble>() {
        cx.remove_global::<Trouble>();
    }
    cx.set_global(local);
    watch(cx);
    crate::ai_switch::start(cx);
    crate::windows::saved_changed(cx);
}

/// Moves the store's files aside, and the secrets with them: a new store
/// numbers its connections from one again, and must not find another's
/// password under that number.
pub fn set_aside() -> std::io::Result<()> {
    let Some(path) = default_path() else {
        return Ok(());
    };
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    aside(&path, now)
}

fn aside(path: &Path, now: u64) -> std::io::Result<()> {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let end = path.extension().unwrap_or_default().to_string_lossy();
    // The secrets first: failing later, they are only asked for again.
    for ending in [
        "secrets".to_owned(),
        format!("{end}-wal"),
        format!("{end}-shm"),
        end.into_owned(),
    ] {
        let from = path.with_file_name(format!("{stem}.{ending}"));
        let to = path.with_file_name(format!("{stem}-set-aside-{now}.{ending}"));
        match std::fs::rename(from, to) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
            Ok(()) | Err(_) => {}
        }
    }
    Ok(())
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

    use super::{Duration, Local, Newest, Trouble};

    #[test]
    fn an_older_read_never_replaces_a_newer_one() {
        let first = std::time::Instant::now();
        let second = first + Duration::from_millis(1);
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

    fn told(local: &mut Local) -> Option<Trouble> {
        let trouble = local.trouble.take().unwrap();
        block_on(async { trouble.await.ok() })
    }

    /// A folder of the test's own.
    fn folder(name: &str) -> std::path::PathBuf {
        let folder = std::env::temp_dir().join(format!("sqz-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&folder).ok(); // none left from before is as well
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn two_copies_never_have_the_file_at_once() {
        let folder = folder("copies");
        let path = folder.join("s.db");
        let mut first = Local::start(Some(path.clone())).unwrap();
        assert_eq!(block_on(first.ask(|_| 1)), Some(1));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let rights = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(rights & 0o777, 0o600);
        }
        let mut second = Local::start(Some(path.clone())).unwrap();
        assert_eq!(told(&mut second), Some(Trouble::AnotherCopy));
        assert_eq!(block_on(second.ask(|_| 1)), None);
        // One opened just as the other quits waits for it.
        let mut third = Local::start(Some(path)).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        first.stop();
        assert_eq!(told(&mut third), None);
        assert_eq!(block_on(third.ask(|_| 3)), Some(3));
        drop(third);
        std::fs::remove_dir_all(folder).ok();
    }

    /// A broken file says so and stays as it is; set aside, a new one is
    /// made, and no password is left for its first connection to find.
    #[test]
    fn a_broken_file_is_said_and_only_ever_moved() {
        let folder = folder("broken");
        let path = folder.join("s.db");
        let junk = "this is no database, and longer than its header is. ".repeat(40);
        std::fs::write(&path, &junk).unwrap();
        std::fs::write(folder.join("s.secrets"), "a secret").unwrap();
        let mut local = Local::start(Some(path.clone())).unwrap();
        assert!(matches!(told(&mut local), Some(Trouble::Broken { .. })));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), junk);
        drop(local);
        super::aside(&path, 7).unwrap();
        let moved = folder.join("s-set-aside-7.db");
        assert_eq!(std::fs::read_to_string(moved).unwrap(), junk);
        assert!(folder.join("s-set-aside-7.secrets").exists());
        assert!(!folder.join("s.secrets").exists());
        let mut local = Local::start(Some(path)).unwrap();
        assert_eq!(told(&mut local), None);
        drop(local);
        std::fs::remove_dir_all(folder).ok();
    }

    fn block_on<T>(future: impl Future<Output = T>) -> T {
        let mut future = std::pin::pin!(future);
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        loop {
            if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut context) {
                return value;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}
