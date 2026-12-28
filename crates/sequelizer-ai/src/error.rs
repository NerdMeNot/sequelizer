use rig_core::ProviderError;
use rig_core::providers::registry::ConnectError;

/// Everything the gateway can fail with. Messages are written for the person
/// using the app: they say what happened and, where there is one, what to do.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A model reference that is not `vendor/model`.
    #[error(
        "“{reference}” is not a model reference; write it as vendor/model, e.g. anthropic/claude-sonnet-5-5"
    )]
    MalformedReference { reference: Box<str> },

    /// Not a model this app can ask Vertex AI for, or no sign-in to ask with.
    #[error("this model can't be asked for here")]
    Unserved,

    /// rig could not build the model: unknown vendor, missing key, and so on.
    /// Boxed, like [`Self::Provider`], so every `Result` stays two words wide.
    #[error("could not set up the model: {0}")]
    Connect(Box<ConnectError>),

    /// The provider answered with an error, or could not be reached.
    #[error("the provider refused or failed the request: {0}")]
    Provider(Box<ProviderError>),

    /// The provider ended the turn with its own error, such as a refusal.
    #[error("the model ended the reply with an error: {0}")]
    Turn(Box<str>),
}

impl From<ConnectError> for Error {
    fn from(error: ConnectError) -> Self {
        Self::Connect(Box::new(error))
    }
}

impl From<ProviderError> for Error {
    fn from(error: ProviderError) -> Self {
        Self::Provider(Box::new(error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_stay_small() {
        assert!(
            size_of::<Error>() <= 3 * size_of::<usize>(),
            "{}",
            size_of::<Error>()
        );
    }
}
