//! Connection passwords, in the macOS Keychain and nowhere else.
//!
//! A password is stored under the app's service name with the connection's
//! id as the account and read when a window connects. The connection's own
//! task on the IO thread keeps it while it is open, so Admin, its jobs,
//! another database and the assistant open their connections like it
//! (`db::Credentials::like`) instead of asking the Keychain, and the person
//! again, each time. It is never logged, written to Sequelizer's own store,
//! or kept in a view.

use security_framework::passwords::{
    PasswordOptions, delete_generic_password, generic_password, set_generic_password,
};

/// What the Keychain says when there is no such item.
const NOT_FOUND: i32 = -25300;

/// Where Sequelizer's items live in the Keychain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Secrets {
    service: &'static str,
}

/// The Keychain refused, with its own reason.
#[derive(Debug)]
pub struct KeychainError(security_framework::base::Error);

impl std::fmt::Display for KeychainError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the Keychain refused: {}", self.0)
    }
}

impl std::error::Error for KeychainError {}

impl From<security_framework::base::Error> for KeychainError {
    fn from(error: security_framework::base::Error) -> Self {
        Self(error)
    }
}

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
        set_generic_password(self.service, account, password.as_bytes())?;
        Ok(())
    }

    /// The password for `account`, or `None` when none is stored. A
    /// password that is not UTF-8 counts as none: we never store one.
    pub fn get(self, account: &str) -> Result<Option<Box<str>>, KeychainError> {
        match generic_password(PasswordOptions::new_generic_password(self.service, account)) {
            Ok(bytes) => Ok(String::from_utf8(bytes).ok().map(String::into_boxed_str)),
            Err(error) if error.code() == NOT_FOUND => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Forgets the password for `account`. Forgetting one that is not
    /// there is not an error.
    pub fn delete(self, account: &str) -> Result<(), KeychainError> {
        match delete_generic_password(self.service, account) {
            Err(error) if error.code() != NOT_FOUND => Err(error.into()),
            _ => Ok(()),
        }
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
