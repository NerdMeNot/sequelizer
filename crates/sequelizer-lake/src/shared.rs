//! The `DuckDB` files this program has open as catalogs, each in one
//! `DuckDB` whatever number of windows use it.
//!
//! The one piece of state in this crate that belongs to no lake: which
//! files are open is a fact about the program, and two `DuckDB`s on one
//! file would corrupt it. macOS's file locks don't stop that: they are
//! held by the program, not by whoever in it opened the file.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use crate::Result;

/// One `DuckDB` with a lake attached, to connect to again and again.
#[derive(Debug)]
pub(crate) struct Instance(Mutex<duckdb::Connection>);

impl Instance {
    /// Another connection to it.
    pub(crate) fn connection(&self) -> Result<duckdb::Connection> {
        Ok(self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .try_clone()?)
    }
}

static OPEN: Mutex<BTreeMap<PathBuf, Weak<Instance>>> = Mutex::new(BTreeMap::new());

/// The instance that has the file at `path` open, or the one `open`
/// makes. Two that ask at once wait for each other.
pub(crate) fn instance(
    path: &str,
    open: impl FnOnce() -> Result<duckdb::Connection>,
) -> Result<Arc<Instance>> {
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| Path::new(path).to_owned());
    let mut files = OPEN.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(instance) = files.get(&path).and_then(Weak::upgrade) {
        return Ok(instance);
    }
    let instance = Arc::new(Instance(Mutex::new(open()?)));
    files.retain(|_, instance| instance.strong_count() > 0);
    files.insert(path, Arc::downgrade(&instance));
    Ok(instance)
}
