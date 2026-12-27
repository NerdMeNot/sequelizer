//! The `DuckDB` files this program has open, as databases or as lakes'
//! catalogs, each in one `DuckDB` whatever number of windows use it.
//!
//! The one piece of state in this crate that belongs to no lake: which
//! files are open is a fact about the program, and two `DuckDB`s on one
//! file would corrupt it. macOS's file locks don't stop that: they are
//! held by the program, not by whoever in it opened the file.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use crate::{Error, Result};

/// What a file is open as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum What {
    Catalog,
    File,
}

/// One `DuckDB` with a file attached, to connect to again and again.
#[derive(Debug)]
pub(crate) struct Instance {
    first: Mutex<duckdb::Connection>,
    what: What,
    /// Dropped after the connection, as fields go in this order: whoever
    /// hears it knows the file is closed.
    _open: Sender<Infallible>,
}

/// A file that is open, or that is closing.
#[derive(Debug)]
struct Held {
    instance: Weak<Instance>,
    /// Hears the end of the instance, once the file is written and closed.
    closed: Receiver<Infallible>,
}

impl Held {
    fn is_closed(&self) -> bool {
        self.closed.try_recv() == Err(TryRecvError::Disconnected)
    }
}

impl Instance {
    /// Another connection to it.
    pub(crate) fn connection(&self) -> Result<duckdb::Connection> {
        Ok(self
            .first
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .try_clone()?)
    }
}

static OPEN: Mutex<BTreeMap<PathBuf, Held>> = Mutex::new(BTreeMap::new());

/// The one name of the file at `path`, whatever links lead to it. A file
/// about to be made goes by its folder's: it must be found under the same
/// name once it is there.
fn known_as(path: &Path) -> PathBuf {
    let made_soon = || {
        let folder = path.parent().filter(|folder| *folder != Path::new(""));
        let folder = std::fs::canonicalize(folder.unwrap_or_else(|| Path::new("."))).ok()?;
        Some(folder.join(path.file_name()?))
    };
    std::fs::canonicalize(path)
        .ok()
        .or_else(made_soon)
        .unwrap_or_else(|| path.to_owned())
}

/// The instance that has the file at `path` open, or the one `open`
/// makes. Two that ask at once wait for each other, and one that asks as
/// the last window on the file closes waits until it is closed: closing
/// writes to it.
pub(crate) fn instance(
    path: &str,
    what: What,
    open: impl FnOnce() -> Result<duckdb::Connection>,
) -> Result<Arc<Instance>> {
    let path = known_as(Path::new(path));
    let mut files = OPEN.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(instance) = files.get(&path).and_then(|held| held.instance.upgrade()) {
        return if instance.what == what {
            Ok(instance)
        } else {
            Err(Error::OpenAsAnother(what == What::File))
        };
    }
    if let Some(held) = files.remove(&path) {
        // Nothing is ever sent: this ends when the instance has.
        held.closed.recv().ok();
    }
    let (open_still, closed) = channel();
    let instance = Arc::new(Instance {
        first: Mutex::new(open()?),
        what,
        _open: open_still,
    });
    files.retain(|_, held| !held.is_closed());
    let held = Held {
        instance: Arc::downgrade(&instance),
        closed,
    };
    files.insert(path, held);
    Ok(instance)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use super::{Instance, What, instance};

    /// Nobody has the file any more, but it is still being closed: who
    /// opens it again waits for that.
    #[test]
    fn a_file_closing_is_not_opened_until_it_is_closed() {
        let path = std::env::temp_dir().join(format!("sqz-closing-{}.db", std::process::id()));
        let path = path.to_str().unwrap();
        let open = || Ok(duckdb::Connection::open_in_memory()?);
        let first = instance(path, What::File, open).unwrap();
        assert!(Arc::ptr_eq(
            &first,
            &instance(path, What::File, open).unwrap()
        ));
        let Instance {
            first,
            _open: open_still,
            ..
        } = Arc::into_inner(first).unwrap();
        std::thread::scope(|threads| {
            let again = threads.spawn(|| instance(path, What::File, open).map(drop));
            std::thread::sleep(Duration::from_millis(150));
            assert!(!again.is_finished(), "it waits");
            drop((first, open_still));
            again.join().unwrap().unwrap();
        });
    }
}
