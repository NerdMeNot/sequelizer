//! What the AI settings screen lists: every provider rig can configure, and
//! every model its catalog knows, read in place from rig's built-in catalog.

use rig_core::catalog::{Catalog, ModelSpec};
use rig_core::providers::registry::{Format, ProviderId};

/// A provider rig can configure: a vendor in one request format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderInfo(ProviderId);

impl ProviderInfo {
    /// The vendor name used in model references, such as `anthropic`.
    #[must_use]
    pub fn vendor(self) -> &'static str {
        self.0.vendor()
    }

    /// The request format it speaks (`openai`, `anthropic`, `gemini`).
    #[must_use]
    pub fn format(self) -> Option<Format> {
        self.0.format()
    }

    /// Whether it needs a key. Local servers such as Ollama do not.
    #[must_use]
    pub fn needs_key(self) -> bool {
        self.0.requires_credential()
    }

    /// The environment variables rig reads its key from, in order.
    #[must_use]
    pub fn key_envs(self) -> Vec<&'static str> {
        self.0.api_key_envs()
    }
}

/// Every vendor this build of rig can configure, once each, in its primary
/// request format (rig registers some vendors, such as Ollama, in two).
pub fn providers() -> impl Iterator<Item = ProviderInfo> {
    ProviderId::all()
        .filter(|id| ProviderId::catalog(id.vendor()) == Some(*id))
        .map(ProviderInfo)
}

/// One row of rig's model catalog, borrowed: nothing is copied out of it.
#[derive(Debug, Clone, Copy)]
pub struct ModelInfo<'a>(&'a ModelSpec);

impl<'a> ModelInfo<'a> {
    /// The vendor's model id.
    #[must_use]
    pub fn id(self) -> &'a str {
        &self.0.id
    }

    /// A name for people.
    #[must_use]
    pub fn display_name(self) -> &'a str {
        &self.0.display_name
    }

    /// The vendor the catalog files the model under.
    #[must_use]
    pub fn vendor(self) -> &'static str {
        self.0.provider.vendor()
    }

    /// The most tokens one request can hold, if known.
    #[must_use]
    pub fn context_window(self) -> Option<u32> {
        self.0.context_window
    }

    /// List prices in USD per million tokens: `(input, output)`.
    #[must_use]
    pub fn price_per_million(self) -> Option<(f64, f64)> {
        self.0
            .pricing
            .map(|pricing| (pricing.input, pricing.output))
    }

    /// Whether the model can call tools, which the assistant needs to read
    /// the catalog and run read-only queries.
    #[must_use]
    pub fn calls_tools(self) -> bool {
        self.0.tools
    }

    /// Whether the vendor has deprecated it.
    #[must_use]
    pub fn deprecated(self) -> bool {
        self.0.deprecated
    }
}

/// The catalog's models for `vendor`, deprecated ones included (the screen
/// decides whether to show them).
pub fn models(vendor: &str) -> impl Iterator<Item = ModelInfo<'static>> + '_ {
    Catalog::builtin()
        .iter()
        .filter(move |spec| spec.provider.vendor() == vendor)
        .map(ModelInfo)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_hosted_and_local_providers() {
        let vendors: Vec<&str> = providers().map(ProviderInfo::vendor).collect();
        for expected in ["openai", "anthropic", "gcp.gemini", "ollama", "openrouter"] {
            assert!(
                vendors.contains(&expected),
                "{expected} missing from {vendors:?}"
            );
        }
    }

    #[test]
    fn lists_each_vendor_once() {
        let vendors: Vec<&str> = providers().map(ProviderInfo::vendor).collect();
        let unique: std::collections::BTreeSet<&str> = vendors.iter().copied().collect();
        assert_eq!(vendors.len(), unique.len(), "{vendors:?}");
    }

    #[test]
    fn local_servers_need_no_key() {
        let ollama = providers().find(|p| p.vendor() == "ollama").unwrap();
        assert!(!ollama.needs_key());
    }

    #[test]
    fn catalog_has_priced_anthropic_models() {
        let priced = models("anthropic")
            .filter(|m| m.price_per_million().is_some())
            .count();
        assert!(priced > 0);
    }
}
