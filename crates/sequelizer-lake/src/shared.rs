//! The `DuckDB` files this program has open, as databases or as lakes'
//! catalogs, each in one `DuckDB` whatever number of windows use it.
//!
//! The one piece of state in this crate that belongs to no lake: which
//! files are open is a fact about the program, and two `DuckDB`s on one
//! file would corrupt it. macOS's file locks don't stop that: they are
//! held by the program, not by whoever in it opened the file.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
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

static OPEN: Mutex<BTreeMap<PathBuf, Weak<Instance>>> = Mutex::new(BTreeMap::new());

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
/// makes. Two that ask at once wait for each other.
pub(crate) fn instance(
    path: &str,
    what: What,
    open: impl FnOnce() -> Result<duckdb::Connection>,
) -> Result<Arc<Instance>> {
    let path = known_as(Path::new(path));
    let mut files = OPEN.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(instance) = files.get(&path).and_then(Weak::upgrade) {
        return if instance.what == what {
            Ok(instance)
        } else {
            Err(Error::OpenAsAnother(what == What::File))
        };
    }
    let instance = Arc::new(Instance {
        first: Mutex::new(open()?),
        what,
    });
    files.retain(|_, instance| instance.strong_count() > 0);
    files.insert(path, Arc::downgrade(&instance));
    Ok(instance)
}
