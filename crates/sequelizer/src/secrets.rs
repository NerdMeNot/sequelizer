//! Passwords and keys, in the system's credential store and nowhere else:
//! the Keychain on macOS, Credential Manager on Windows.
//!
//! A password is stored under the app's service name with the connection's
//! id as the account and read when a window connects. The connection's own
//! task on the IO thread keeps it while it is open, so Admin, its jobs,
//! another database and the assistant open their connections like it
//! (`db::Credentials::like`) instead of asking the store, and the person
//! again, each time. It is never logged, written to Sequelizer's own store,
//! or kept in a view.

/// Where Sequelizer's items live in the credential store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Secrets {
    service: &'static str,
}

/// The system's credential store, as people call it: "the Keychain".
pub const STORE_NAME: &str = platform::NAME;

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

    /// Forgets the password for `account`. Forgetting one that is not
    /// there is not an error.
    pub fn delete(self, account: &str) -> Result<(), KeychainError> {
        platform::delete(self.service, account)
    }
}

/// The macOS Keychain, through Security.framework.
#[cfg(target_os = "macos")]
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
#[cfg(windows)]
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
#[cfg(not(any(target_os = "macos", windows)))]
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
