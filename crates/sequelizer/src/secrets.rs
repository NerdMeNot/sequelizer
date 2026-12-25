//! Passwords and keys. By default they are kept in Sequelizer's own
//! secrets file, beside its store and readable only by the person (mode
//! 0600), as other database apps keep them when their keychain is off:
//! until the app is signed with a stable Team ID, macOS's Keychain asks
//! again after every build. With the `keychain` feature they go to the
//! system's credential store instead: the Keychain on macOS, Credential
//! Manager on Windows.
//!
//! A password is stored under the app's service name with the connection's
//! id as the account and read when a window connects. The connection's own
//! task on the IO thread keeps it while it is open, so
//! another database and the assistant open their connections like it
//! (`db::Credentials::like`) instead of asking the store, and the person
//! again, each time. It is never logged, written to Sequelizer's own store,
//! or kept in a view.

/// Where Sequelizer's items live in the credential store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Secrets {
    service: &'static str,
}

/// Where secrets are kept, as people call it: "the Keychain", or
/// Sequelizer's own file.
pub const STORE_NAME: &str = platform::NAME;

/// The same as a literal, for `concat!` and format strings.
#[cfg(not(feature = "keychain"))]
macro_rules! store_name {
    () => {
        "Sequelizer's secrets file"
    };
}
#[cfg(all(feature = "keychain", target_os = "macos"))]
macro_rules! store_name {
    () => {
        "the Keychain"
    };
}
#[cfg(all(feature = "keychain", windows))]
macro_rules! store_name {
    () => {
        "Credential Manager"
    };
}
#[cfg(all(feature = "keychain", not(any(target_os = "macos", windows))))]
macro_rules! store_name {
    () => {
        "this system"
    };
}
pub(crate) use store_name;

/// The credential store refused, with its own reason.
#[derive(Debug)]
pub struct KeychainError(Box<str>);

impl std::fmt::Display for KeychainError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} refused: {}", platform::NAME, self.0)
    }
}

impl std::error::Error for KeychainError {}

impl Secrets {
    /// Connection passwords.
    pub const CONNECTIONS: Self = Self {
        service: "dev.sequelizer.connection",
    };

    /// AI providers' API keys, one per vendor (`anthropic`, `openai`, …).
    pub const AI: Self = Self {
        service: "dev.sequelizer.ai",
    };

    /// Stores `password` for `account`, replacing any before it.
    pub fn set(self, account: &str, password: &str) -> Result<(), KeychainError> {
        platform::set(self.service, account, password)
    }

    /// The password for `account`, or `None` when none is stored. A
    /// password that is not UTF-8 counts as none: we never store one.
    pub fn get(self, account: &str) -> Result<Option<Box<str>>, KeychainError> {
        platform::get(self.service, account)
    }

    /// Whether nothing is stored for `account`, as far as can be told
    /// without asking the person: the Keychain may ask, so there it is
    /// only known once it is read.
    pub fn lacks(self, account: &str) -> bool {
        cfg!(not(feature = "keychain")) && matches!(self.get(account), Ok(None))
    }

    /// Forgets the password for `account`. Forgetting one that is not
    /// there is not an error.
    pub fn delete(self, account: &str) -> Result<(), KeychainError> {
        platform::delete(self.service, account)
    }
}

/// The macOS Keychain, through Security.framework.
#[cfg(all(feature = "keychain", target_os = "macos"))]
mod platform {
    use security_framework::passwords::{
        PasswordOptions, delete_generic_password, generic_password, set_generic_password,
    };

    use super::KeychainError;

    pub const NAME: &str = "the Keychain";

    /// What the Keychain says when there is no such item.
    const NOT_FOUND: i32 = -25300;

    fn refused(error: security_framework::base::Error) -> KeychainError {
        KeychainError(error.to_string().into())
    }

    pub fn set(service: &str, account: &str, password: &str) -> Result<(), KeychainError> {
        set_generic_password(service, account, password.as_bytes()).map_err(refused)
    }

    pub fn get(service: &str, account: &str) -> Result<Option<Box<str>>, KeychainError> {
        match generic_password(PasswordOptions::new_generic_password(service, account)) {
            Ok(bytes) => Ok(String::from_utf8(bytes).ok().map(String::into_boxed_str)),
            Err(error) if error.code() == NOT_FOUND => Ok(None),
            Err(error) => Err(refused(error)),
        }
    }

    pub fn delete(service: &str, account: &str) -> Result<(), KeychainError> {
        match delete_generic_password(service, account) {
            Err(error) if error.code() != NOT_FOUND => Err(refused(error)),
            _ => Ok(()),
        }
    }
}

/// Windows Credential Manager, through keyring-core's Windows store.
#[cfg(all(feature = "keychain", windows))]
mod platform {
    use std::sync::Arc;

    use keyring_core::{CredentialStore, Entry, Error};

    use super::KeychainError;

    pub const NAME: &str = "Credential Manager";

    fn refused(error: &Error) -> KeychainError {
        KeychainError(error.to_string().into())
    }

    fn entry(service: &str, account: &str) -> Result<Entry, KeychainError> {
        let store: Arc<CredentialStore> =
            windows_native_keyring_store::Store::new().map_err(|e| refused(&e))?;
        Entry::new_in_store(&store, service, account).map_err(|e| refused(&e))
    }

    pub fn set(service: &str, account: &str, password: &str) -> Result<(), KeychainError> {
        entry(service, account)?
            .set_password(password)
            .map_err(|e| refused(&e))
    }

    pub fn get(service: &str, account: &str) -> Result<Option<Box<str>>, KeychainError> {
        match entry(service, account)?.get_password() {
            Ok(password) => Ok(Some(password.into_boxed_str())),
            Err(Error::NoEntry | Error::BadEncoding(_)) => Ok(None),
            Err(error) => Err(refused(&error)),
        }
    }

    pub fn delete(service: &str, account: &str) -> Result<(), KeychainError> {
        match entry(service, account)?.delete_credential() {
            Err(Error::NoEntry) | Ok(()) => Ok(()),
            Err(error) => Err(refused(&error)),
        }
    }
}

/// Elsewhere there is no credential store yet: nothing is kept, and the
/// person is asked each time.
#[cfg(all(feature = "keychain", not(any(target_os = "macos", windows))))]
mod platform {
    use super::KeychainError;

    pub const NAME: &str = "this system";

    fn none() -> KeychainError {
        KeychainError("Sequelizer has no credential store here yet".into())
    }

    pub fn set(_: &str, _: &str, _: &str) -> Result<(), KeychainError> {
        Err(none())
    }

    pub fn get(_: &str, _: &str) -> Result<Option<Box<str>>, KeychainError> {
        Ok(None)
    }

    pub fn delete(_: &str, _: &str) -> Result<(), KeychainError> {
        Ok(())
    }
}

/// Sequelizer's own secrets file: one line per secret, `service`,
/// `account` and the secret separated by tabs, each escaped. Written whole
/// to a new file (mode 0600 where the system has modes) and moved into
/// place, under a lock file so two writers never lose each other's change.
#[cfg(not(feature = "keychain"))]
mod platform {
    use std::fs::{File, OpenOptions};
    use std::io::{ErrorKind, Write as _};
    use std::path::{Path, PathBuf};

    use super::KeychainError;

    pub const NAME: &str = store_name!();

    /// The file: beside the store, `<store name>.secrets`.
    fn path() -> Result<PathBuf, KeychainError> {
        crate::local::default_path()
            .map(|store| store.with_extension("secrets"))
            .ok_or_else(|| failed("there is no home folder to keep it in"))
    }

    fn failed(why: impl std::fmt::Display) -> KeychainError {
        KeychainError(why.to_string().into())
    }

    pub fn set(service: &str, account: &str, password: &str) -> Result<(), KeychainError> {
        change_at(&path()?, service, account, Some(password))
    }

    pub fn get(service: &str, account: &str) -> Result<Option<Box<str>>, KeychainError> {
        get_at(&path()?, service, account)
    }

    pub fn delete(service: &str, account: &str) -> Result<(), KeychainError> {
        change_at(&path()?, service, account, None)
    }

    pub(super) fn get_at(
        path: &Path,
        service: &str,
        account: &str,
    ) -> Result<Option<Box<str>>, KeychainError> {
        let text = read(path)?;
        Ok(entries(&text)
            .find(|(s, a, _)| s == service && a == account)
            .map(|(_, _, secret)| secret.into_boxed_str()))
    }

    /// Sets (`Some`) or forgets (`None`) one secret, keeping the rest.
    pub(super) fn change_at(
        path: &Path,
        service: &str,
        account: &str,
        secret: Option<&str>,
    ) -> Result<(), KeychainError> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(failed)?;
        }
        let lock = private(&path.with_extension("secrets-lock"), false)?;
        lock.lock().map_err(failed)?;
        let text = read(path)?;
        let kept = entries(&text).filter(|(s, a, _)| !(s == service && a == account));
        let lines: String = kept
            .map(|(s, a, x)| line(&s, &a, &x))
            .chain(secret.map(|x| line(service, account, x)))
            .collect();
        let fresh = path.with_extension("secrets-new");
        let mut file = private(&fresh, true)?;
        file.write_all(lines.as_bytes()).map_err(failed)?;
        file.sync_all().map_err(failed)?;
        std::fs::rename(&fresh, path).map_err(failed)?;
        // The lock is released when `lock` is dropped.
        Ok(())
    }

    /// Opens `path` for writing, readable only by the person.
    fn private(path: &Path, truncate: bool) -> Result<File, KeychainError> {
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(truncate);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        options.open(path).map_err(failed)
    }

    fn read(path: &Path) -> Result<String, KeychainError> {
        match std::fs::read_to_string(path) {
            Ok(text) => Ok(text),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(String::new()),
            Err(error) => Err(failed(error)),
        }
    }

    /// The file's secrets; a line that doesn't read is skipped.
    fn entries(text: &str) -> impl Iterator<Item = (String, String, String)> + '_ {
        text.lines().filter_map(|line| {
            let mut fields = line.split('\t').map(unescape);
            Some((fields.next()?, fields.next()?, fields.next()?))
        })
    }

    fn line(service: &str, account: &str, secret: &str) -> String {
        format!(
            "{}\t{}\t{}\n",
            escape(service),
            escape(account),
            escape(secret)
        )
    }

    /// Backslash, tab and line ends written as `\\`, `\t`, `\n`, `\r`.
    fn escape(text: &str) -> String {
        text.chars()
            .fold(String::with_capacity(text.len()), |mut out, c| {
                match c {
                    '\\' => out.push_str("\\\\"),
                    '\t' => out.push_str("\\t"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    c => out.push(c),
                }
                out
            })
    }

    fn unescape(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some(other) => out.push(other),
                None => {}
            }
        }
        out
    }
}

#[cfg(test)]
#[cfg(not(feature = "keychain"))]
mod file_tests {
    use super::platform::{change_at, get_at};

    #[test]
    fn a_secret_round_trips_is_replaced_and_forgotten_and_others_stay() {
        let folder = std::env::temp_dir().join(format!("sqz-secrets-{}", std::process::id()));
        let path = folder.join("store.secrets");
        let awkward = "pä\tss\nwörd \\ with\r spaces";
        assert_eq!(get_at(&path, "svc", "one").unwrap(), None);
        change_at(&path, "svc", "one", Some(awkward)).unwrap();
        change_at(&path, "svc", "two", Some("second")).unwrap();
        change_at(&path, "other", "one", Some("elsewhere")).unwrap();
        assert_eq!(
            get_at(&path, "svc", "one").unwrap().as_deref(),
            Some(awkward)
        );
        change_at(&path, "svc", "one", Some("replaced")).unwrap();
        assert_eq!(
            get_at(&path, "svc", "one").unwrap().as_deref(),
            Some("replaced")
        );
        change_at(&path, "svc", "one", None).unwrap();
        assert_eq!(get_at(&path, "svc", "one").unwrap(), None);
        assert_eq!(
            get_at(&path, "svc", "two").unwrap().as_deref(),
            Some("second")
        );
        assert_eq!(
            get_at(&path, "other", "one").unwrap().as_deref(),
            Some("elsewhere")
        );
        // Forgetting twice is fine.
        change_at(&path, "svc", "one", None).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "only its owner may read it");
        }
        std::fs::remove_dir_all(folder).unwrap();
    }
}

#[cfg(test)]
#[cfg(feature = "keychain-tests")]
mod tests {
    use super::Secrets;

    const TEST: Secrets = Secrets {
        service: "dev.sequelizer.test",
    };

    #[test]
    fn a_password_round_trips_and_can_be_forgotten() {
        let account = format!("round-trip-{}", std::process::id());
        assert_eq!(TEST.get(&account).unwrap(), None);
        TEST.set(&account, "pässwörd with spaces").unwrap();
        assert_eq!(
            TEST.get(&account).unwrap().as_deref(),
            Some("pässwörd with spaces")
        );
        TEST.set(&account, "replaced").unwrap();
        assert_eq!(TEST.get(&account).unwrap().as_deref(), Some("replaced"));
        TEST.delete(&account).unwrap();
        assert_eq!(TEST.get(&account).unwrap(), None);
        // Forgetting twice is fine.
        TEST.delete(&account).unwrap();
    }
}
