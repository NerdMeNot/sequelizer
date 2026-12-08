use rig_core::wire::Secret;

/// Where a model's key comes from.
///
/// The app reads keys from the macOS Keychain and passes them in as
/// [`Credential::Key`]; [`Credential::Environment`] is for development and for
/// people who already export `ANTHROPIC_API_KEY` and friends.
#[derive(Debug)]
pub enum Credential {
    /// Read the vendor's usual environment variable (rig knows which).
    Environment,
    /// A key the caller holds. Its `Debug` output is redacted.
    Key(Secret),
    /// No key: a local server such as Ollama, or Bedrock, which signs with
    /// the AWS credential chain instead.
    None,
}

impl Credential {
    /// A key the caller holds.
    #[must_use]
    pub fn key(key: impl Into<Secret>) -> Self {
        Self::Key(key.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_never_shows_the_key() {
        let shown = format!("{:?}", Credential::key("sk-ant-very-secret"));
        assert!(!shown.contains("very-secret"), "{shown}");
    }
}
