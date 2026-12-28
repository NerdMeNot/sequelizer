//! The `SEQUELIZER_DEV_…` variables, which drive the app for a screenshot or
//! a check (`docs/trying-the-app.md`). A released app has none of them:
//! they are read in debug builds, and with the `dev-switches` feature.

use std::env::{self, VarError};
use std::ffi::OsString;

const ON: bool = cfg!(any(debug_assertions, feature = "dev-switches"));

/// The switch `name`, as [`env::var`] reads it.
pub fn var(name: &str) -> Result<String, VarError> {
    if ON {
        env::var(name)
    } else {
        Err(VarError::NotPresent)
    }
}

/// The switch `name`, as [`env::var_os`] reads it.
pub fn var_os(name: &str) -> Option<OsString> {
    if ON { env::var_os(name) } else { None }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    /// Every line of the sources under `folder` that reads one of the
    /// switches around this module.
    fn around(folder: &Path, found: &mut Vec<String>) {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                around(&path, found);
            } else if path.extension().is_some_and(|kind| kind == "rs") {
                let text = fs::read_to_string(&path).unwrap();
                // As rustfmt may break the line after the bracket.
                let joined: String = text.split_whitespace().collect();
                // Its name may be put together there: `format!("…")`.
                let reads = joined.split("env::var").skip(1).any(|after| {
                    let name: String = after.chars().take(32).collect();
                    name.contains("SEQUELIZER_DEV")
                });
                if reads {
                    found.push(path.display().to_string());
                }
            }
        }
    }

    #[test]
    fn switches_are_read_here_alone() {
        let mut found = Vec::new();
        around(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut found,
        );
        assert!(found.is_empty(), "use crate::switches: {found:#?}");
    }
}
