//! What the AI settings screen lists: every provider rig can configure, and
//! every model its catalog knows, read in place from rig's built-in catalog.

use rig_core::catalog::{Catalog, ModelSpec};
use rig_core::providers::openai::wire::Dialect;
use rig_core::providers::registry::ProviderId;

use crate::server;

/// Who can be asked: a vendor rig can configure, in one request format, or
/// a server at an address of the person's own.
#[derive(Debug, Clone, Copy)]
pub struct ProviderInfo(Reached);

#[derive(Debug, Clone, Copy)]
enum Reached {
    /// By name: what rig keeps of one is large, and found again by it.
    Registered(&'static str),
    Server(&'static Dialect),
    /// A cloud account of the person's.
    Account(&'static str),
}

impl ProviderInfo {
    /// The vendor name used in model references, such as `anthropic`.
    #[must_use]
    pub fn vendor(self) -> &'static str {
        match self.0 {
            Reached::Registered(vendor) | Reached::Account(vendor) => vendor,
            Reached::Server(dialect) => dialect.name,
        }
    }

    /// Whether it needs a key. Local servers such as Ollama do not, and a
    /// server of the person's own may not.
    #[must_use]
    pub fn needs_key(self) -> bool {
        match self.0 {
            Reached::Registered(vendor) => {
                ProviderId::catalog(vendor).is_some_and(|id| id.requires_credential())
            }
            Reached::Server(_) | Reached::Account(_) => false,
        }
    }

    /// Whether a key can be given: one that needs none may still take one.
    #[must_use]
    pub fn takes_key(self) -> bool {
        self.needs_key() || matches!(self.0, Reached::Server(_))
    }

    /// The environment variables its key is read from, in order.
    #[must_use]
    pub fn key_envs(self) -> Vec<&'static str> {
        match self.0 {
            Reached::Registered(vendor) => {
                ProviderId::catalog(vendor).map_or_else(Vec::new, |id| id.api_key_envs())
            }
            Reached::Server(dialect) => Some(dialect.api_key_env)
                .filter(|name| !name.is_empty())
                .into_iter()
                .collect(),
            Reached::Account(_) => Vec::new(),
        }
    }
}

/// Reached with a sign-in made for another app, whose token runs out in
/// hours: not something to paste here.
const SIGN_INS: [&str; 2] = ["chatgpt", "copilot"];

/// Every vendor this build of rig can configure, once each, in its primary
/// request format (rig registers some vendors, such as Ollama, in two), and
/// the servers and clouds described here.
pub fn providers() -> impl Iterator<Item = ProviderInfo> {
    ProviderId::all()
        .filter(|id| ProviderId::catalog(id.vendor()) == Some(*id))
        .filter(|id| !SIGN_INS.contains(&id.vendor()))
        .map(|id| Reached::Registered(id.vendor()))
        .chain(server::all().map(Reached::Server))
        .chain(crate::cloud::CLOUDS.iter().copied().map(Reached::Account))
        .map(ProviderInfo)
}

/// One row of rig's model catalog, borrowed: nothing is copied out of it.
#[derive(Debug, Clone, Copy)]
pub struct ModelInfo<'a>(&'a ModelSpec);

impl<'a> ModelInfo<'a> {
    pub(crate) const fn of(spec: &'a ModelSpec) -> Self {
        Self(spec)
    }

    pub(crate) const fn spec(self) -> &'a ModelSpec {
        self.0
    }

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

    /// When it was released, as `2026-09-28`: later dates sort after.
    #[must_use]
    pub fn released(self) -> Option<&'a str> {
        self.0.details.release_date.as_deref()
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
        for expected in [
            "openai",
            "anthropic",
            "gcp.gemini",
            "ollama",
            "openrouter",
            "litellm",
        ] {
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
    fn a_server_of_ones_own_may_take_a_key() {
        let find = |vendor| providers().find(|p| p.vendor() == vendor).unwrap();
        assert!(find("litellm").takes_key() && !find("litellm").needs_key());
        assert_eq!(find("litellm").key_envs(), ["LITELLM_API_KEY"]);
        assert_eq!(find("compatible").key_envs(), [""; 0]);
        assert!(!find("ollama").takes_key());
    }

    #[test]
    fn another_apps_sign_in_is_not_offered() {
        assert!(!providers().any(|p| SIGN_INS.contains(&p.vendor())));
    }

    #[test]
    fn catalog_has_priced_anthropic_models() {
        let priced = models("anthropic")
            .filter(|m| m.price_per_million().is_some())
            .count();
        assert!(priced > 0);
    }
}
