use std::fmt;

use crate::Error;

/// A model in rig's catalog, written `vendor/model` and split at the first
/// `/` (`ollama/qwen3:4b` keeps its colon, `openrouter/a/b` keeps `a/b`).
///
/// Holds the text once; [`Self::vendor`] and [`Self::model`] borrow from it.
#[derive(Debug, PartialEq, Eq, Hash)]
pub struct ModelRef {
    text: Box<str>,
    split: usize,
}

impl ModelRef {
    /// Check that `reference` is `vendor/model` with both halves non-empty.
    /// The vendor is not looked up here; [`crate::Gateway::connect`] does that.
    pub fn parse(reference: &str) -> Result<Self, Error> {
        let reference = reference.trim();
        match reference.split_once('/') {
            Some((vendor, model)) if !vendor.is_empty() && !model.is_empty() => Ok(Self {
                text: reference.into(),
                split: vendor.len(),
            }),
            _ => Err(Error::MalformedReference {
                reference: reference.into(),
            }),
        }
    }

    /// The vendor, such as `anthropic`.
    #[must_use]
    pub fn vendor(&self) -> &str {
        self.text.get(..self.split).unwrap_or_default()
    }

    /// The vendor's model id, such as `claude-sonnet-5-5`.
    #[must_use]
    pub fn model(&self) -> &str {
        self.text.get(self.split + 1..).unwrap_or_default()
    }

    /// The whole reference, as rig reads it.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }
}

impl fmt::Display for ModelRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// An Amazon Bedrock model and how to reach it. Credentials come from the
/// AWS chain (profile, SSO, environment, instance role), never from us.
#[cfg(feature = "bedrock")]
#[derive(Debug, PartialEq, Eq)]
pub struct BedrockRoute {
    /// A Bedrock model or inference-profile id, such as
    /// `us.anthropic.claude-sonnet-5-5`.
    pub model_id: Box<str>,
    /// The AWS region; `None` uses the profile's or the environment's.
    pub region: Option<Box<str>>,
    /// A named AWS profile; `None` uses the default chain.
    pub profile: Option<Box<str>>,
}

/// Which model a request goes to.
#[derive(Debug, PartialEq, Eq)]
pub enum Route {
    /// Any model rig's catalog reaches: hosted APIs, OpenAI-compatible
    /// servers, and local ones such as Ollama or llama.cpp.
    Catalog(ModelRef),
    /// Amazon Bedrock, signed with AWS credentials.
    #[cfg(feature = "bedrock")]
    Bedrock(BedrockRoute),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_at_the_first_slash_only() {
        let reference = ModelRef::parse("openrouter/anthropic/claude-sonnet-5-5").unwrap();
        assert_eq!(reference.vendor(), "openrouter");
        assert_eq!(reference.model(), "anthropic/claude-sonnet-5-5");
    }

    #[test]
    fn keeps_colons_in_local_model_tags() {
        let reference = ModelRef::parse("  ollama/qwen3:4b ").unwrap();
        assert_eq!(reference.vendor(), "ollama");
        assert_eq!(reference.model(), "qwen3:4b");
        assert_eq!(reference.as_str(), "ollama/qwen3:4b");
    }

    #[test]
    fn refuses_references_without_both_halves() {
        for bad in ["", "claude", "/claude", "anthropic/", " / "] {
            assert!(
                matches!(ModelRef::parse(bad), Err(Error::MalformedReference { .. })),
                "{bad:?} should be refused"
            );
        }
    }
}
