//! Servers that speak OpenAI's API at an address of the person's own: a
//! `LiteLLM` proxy, or any other (LM Studio, vLLM, a company's gateway). rig's
//! registry knows none, so they are described here, in its terms. Which
//! models one has is its own to say, and so is what they cost; where it
//! doesn't say, list prices stand in for the models rig's catalog knows.

use rig_core::DynModel;
use rig_core::catalog::{Catalog, ModelSpec, Pricing};
use rig_core::operation::Completion;
use rig_core::providers::openai::wire::{Auth, Dialect, OpenAIConfig, Quirks};

use crate::local::LocalModel;
use crate::{Credential, Error, ModelInfo, Spend, group, models, vendor::Group};

/// A `LiteLLM` proxy.
pub(crate) const LITELLM: &str = "litellm";
/// LM Studio's server, on this Mac.
pub(crate) const LM_STUDIO: &str = "lmstudio";
const OLLAMA: &str = "ollama";
/// Any other server that speaks OpenAI's API.
pub(crate) const COMPATIBLE: &str = "compatible";
const AZURE: &str = "azure.openai";

/// OpenAI's API as it is, sending a key only where there is one.
const fn plain() -> Quirks {
    let mut quirks = Quirks::openai();
    quirks.auth = Auth::OptionalBearer;
    quirks
}

static DIALECTS: [Dialect; 3] = [
    Dialect::gateway(LITELLM, "http://localhost:4000/v1", "LITELLM_API_KEY").with_quirks(plain()),
    Dialect::gateway(LM_STUDIO, "http://localhost:1234/v1", "").with_quirks(plain()),
    Dialect::gateway(COMPATIBLE, "", "").with_quirks(plain()),
];

/// Every server described here.
pub(crate) fn all() -> impl Iterator<Item = &'static Dialect> {
    DIALECTS.iter()
}

fn named(vendor: &str) -> Option<&'static Dialect> {
    all().find(|dialect| dialect.name == vendor)
}

/// Where a provider's list of models comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lists {
    /// rig's catalog.
    Catalog,
    /// The server, asked at its address.
    Server,
    /// rig's catalog, but only what the account's region answers to:
    /// [`crate::account_models`].
    Account,
    /// Nowhere: the person types the name. Azure's are the deployments a
    /// company named itself.
    Typed,
}

/// Where `vendor`'s models are listed.
#[must_use]
pub fn lists(vendor: &str) -> Lists {
    match vendor {
        OLLAMA | LM_STUDIO | LITELLM | COMPATIBLE => Lists::Server,
        AZURE => Lists::Typed,
        _ if crate::in_account(vendor) => Lists::Account,
        _ => Lists::Catalog,
    }
}

/// Whether `vendor` has no address of its own: the person gives theirs.
#[must_use]
pub fn needs_address(vendor: &str) -> bool {
    matches!(vendor, LITELLM | COMPATIBLE | AZURE)
}

/// The address `vendor` usually has where nobody changed it, if it has one
/// worth offering.
#[must_use]
pub fn usual_address(vendor: &str) -> Option<&'static str> {
    (vendor == LITELLM).then_some("http://localhost:4000")
}

/// `typed` as requests to `vendor` need it: with `http://` or `https://`,
/// without the end of a longer address pasted whole, and with the `/v1`
/// most servers answer under where no path was given.
#[must_use]
pub fn address_of(vendor: &str, typed: &str) -> String {
    let typed = typed.trim().trim_end_matches('/');
    if typed.is_empty() || !(needs_address(vendor) || matches!(vendor, OLLAMA | LM_STUDIO)) {
        return typed.to_owned();
    }
    let (scheme, rest) = typed.split_once("://").unwrap_or_else(|| {
        let scheme = if on_this_mac(typed) { "http" } else { "https" };
        (scheme, typed)
    });
    let rest = ["/chat/completions", "/models"]
        .iter()
        .find_map(|end| rest.strip_suffix(end))
        .unwrap_or(rest);
    let host = rest.split('/').next().unwrap_or(rest);
    if vendor == AZURE {
        // rig writes the rest: the deployment and the version.
        format!("{scheme}://{host}")
    } else if vendor == OLLAMA {
        // rig writes the rest here too; other guides end it with `/v1`.
        let rest = ["/v1", "/api"]
            .iter()
            .find_map(|end| rest.strip_suffix(end))
            .unwrap_or(rest);
        format!("{scheme}://{rest}")
    } else if host == rest {
        format!("{scheme}://{host}/v1")
    } else {
        format!("{scheme}://{rest}")
    }
}

/// Whether `address` is this Mac itself.
fn on_this_mac(address: &str) -> bool {
    let rest = address.split_once("://").map_or(address, |(_, rest)| rest);
    let host = rest.split('/').next().unwrap_or(rest);
    let name = if host.starts_with('[') {
        host.split_inclusive(']').next().unwrap_or(host)
    } else {
        host.split(':').next().unwrap_or(host)
    };
    matches!(name, "localhost" | "127.0.0.1" | "0.0.0.0" | "[::1]")
}

/// Whether what is sent to `address` can be read on its way: plain http to
/// another machine.
#[must_use]
pub fn is_open(address: &str) -> bool {
    address.starts_with("http://") && !on_this_mac(address)
}

fn config(dialect: &Dialect, credential: Credential, address: Option<&str>) -> OpenAIConfig {
    let config = match credential {
        Credential::Key(key) => OpenAIConfig::with_key(dialect, key),
        Credential::Environment => {
            // Unset, the server is asked without one and says so.
            OpenAIConfig::with_key(
                dialect,
                std::env::var(dialect.api_key_env).unwrap_or_default(),
            )
        }
        Credential::None => OpenAIConfig::with_key(dialect, ""),
    };
    match address {
        Some(address) => config.with_base_url(address_of(dialect.name, address)),
        None => config,
    }
}

/// `model` on the server `vendor` names; the credential back where it
/// names none of these.
pub(crate) fn connect(
    vendor: &str,
    model: &str,
    credential: Credential,
    address: Option<&str>,
) -> Result<DynModel<Completion>, Credential> {
    match named(vendor) {
        Some(dialect) => Ok(config(dialect, credential, address)
            .client()
            .chat(model)
            .erase()),
        None => Err(credential),
    }
}

/// The models the server of `vendor` has for this key, but those that
/// only embed, rank, speak or draw.
pub async fn served_models(
    vendor: &str,
    credential: Credential,
    address: Option<&str>,
) -> Result<Vec<LocalModel>, Error> {
    let Some(dialect) = named(vendor) else {
        return crate::ollama_models(address).await;
    };
    let listed = config(dialect, credential, address)
        .client()
        .list_models()
        .await?;
    Ok(listed
        .data
        .into_iter()
        .filter(|model| answers(&model.id))
        .map(|model| LocalModel {
            calls_tools: listed_as(&model.id).map(ModelInfo::calls_tools),
            id: model.id.into_boxed_str(),
        })
        .collect())
}

/// Whether a model of this name writes words.
pub(crate) fn answers(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    ![
        "embed",
        "minilm",
        "bge-",
        "rerank",
        "whisper",
        "transcribe",
        "tts",
        "dall-e",
        "image",
        "moderation",
    ]
    .iter()
    .any(|other| id.contains(other))
}

/// Who makes the models servers are most often a door to: a name is looked
/// for among theirs.
const MAKERS: [&str; 6] = [
    "anthropic",
    "openai",
    "gcp.gemini",
    "mistral",
    "deepseek",
    "xai",
];

fn spec_of(id: &str) -> Option<&'static ModelSpec> {
    // `anthropic/claude-…`, as proxies name them, or the name alone.
    let name = id.rsplit('/').next().unwrap_or(id);
    MAKERS.iter().find_map(|maker| {
        Catalog::builtin()
            .iter()
            .find(|spec| spec.id == name && spec.provider.vendor() == *maker)
    })
}

/// The catalog's row for a model a server lists as `id`, where it goes by
/// its maker's name for it.
#[must_use]
pub fn listed_as(id: &str) -> Option<ModelInfo<'static>> {
    spec_of(id).map(ModelInfo::of)
}

/// Whether a model a server lists as `id` is one known to think.
pub(crate) fn thinks(vendor: &str, id: &str) -> bool {
    named(vendor).is_some() && spec_of(id).is_some_and(|spec| spec.reasoning.supported())
}

/// List prices for a server's model, for a reply that doesn't say what it
/// cost.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Prices {
    input: f64,
    cached: f64,
    output: f64,
}

impl Prices {
    pub(crate) fn of(vendor: &str, id: &str) -> Option<Self> {
        named(vendor)?;
        Some(Self::listed(spec_of(id)?.pricing?))
    }

    /// For a provider's own model too new for the catalog, which rig then
    /// has no price for: its family's. Without it the month's limit would
    /// count nothing of it.
    pub(crate) fn of_kin(vendor: &str, id: &str) -> Option<Self> {
        if models(vendor).any(|model| model.id() == id && model.price_per_million().is_some()) {
            return None;
        }
        let kin = crate::tier::kin(vendor, id)?;
        Some(Self::listed(kin.spec().pricing?))
    }

    fn listed(pricing: Pricing) -> Self {
        Self {
            input: pricing.input,
            cached: pricing.cache_read.unwrap_or(pricing.input),
            output: pricing.output,
        }
    }

    /// `spend`, with its cost worked out where the reply had none.
    pub(crate) fn fill(self, spend: Spend) -> Spend {
        let (Some(input), Some(output), None) =
            (spend.input_tokens, spend.output_tokens, spend.cost_usd)
        else {
            return spend;
        };
        let cached = spend.cached_tokens.unwrap_or(0).min(input);
        // Token counts are far below f64's exact integers.
        #[expect(
            clippy::cast_precision_loss,
            reason = "token counts are far below f64's exact integer range"
        )]
        let of = |tokens: u64, price: f64| tokens as f64 * price / 1e6;
        Spend {
            cost_usd: Some(
                of(input - cached, self.input) + of(cached, self.cached) + of(output, self.output),
            ),
            ..spend
        }
    }
}

/// Whether `vendor` is a server on this Mac or one of the person's own: a
/// failure to reach it is theirs to put right.
pub(crate) fn is_theirs(vendor: &str) -> bool {
    group(vendor) == Group::OnThisMac || named(vendor).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_put_right() {
        for (typed, sent) in [
            ("http://localhost:4000", "http://localhost:4000/v1"),
            ("localhost:4000/", "http://localhost:4000/v1"),
            ("llm.example.com", "https://llm.example.com/v1"),
            ("https://example.com/proxy", "https://example.com/proxy"),
            (
                "https://example.com/openai/v1/chat/completions",
                "https://example.com/openai/v1",
            ),
            (
                "http://localhost:4000/v1/models",
                "http://localhost:4000/v1",
            ),
            ("", ""),
        ] {
            assert_eq!(address_of(LITELLM, typed), sent, "{typed}");
            assert_eq!(address_of(LM_STUDIO, typed), sent, "{typed}");
        }
        for typed in [
            "localhost:11434",
            "http://localhost:11434/v1/",
            "http://localhost:11434/api",
        ] {
            assert_eq!(
                address_of(OLLAMA, typed),
                "http://localhost:11434",
                "{typed}"
            );
        }
        assert_eq!(
            address_of(AZURE, "https://shop.openai.azure.com/openai/v1/"),
            "https://shop.openai.azure.com"
        );
        // A hosted provider's own address is sent as typed.
        assert_eq!(
            address_of("openai", "https://proxy.example.com"),
            "https://proxy.example.com"
        );
    }

    #[test]
    fn plain_http_to_another_machine_can_be_read() {
        assert!(is_open("http://llm.internal:4000/v1"));
        assert!(is_open("http://localhost.example.com/v1"));
        assert!(!is_open("https://llm.internal/v1"));
        assert!(!is_open("http://localhost:4000/v1"));
        assert!(!is_open("http://127.0.0.1:4000"));
        assert!(!is_open("http://[::1]:4000"));
    }

    #[test]
    fn a_makers_model_is_known_behind_a_server() {
        let model = crate::check_model("anthropic").unwrap();
        for id in [model.id().to_owned(), format!("anthropic/{}", model.id())] {
            assert_eq!(listed_as(&id).map(ModelInfo::id), Some(model.id()));
            assert!(Prices::of(LITELLM, &id).is_some());
        }
        assert!(listed_as("our-own-model").is_none());
        assert!(Prices::of(LITELLM, "our-own-model").is_none());
        // rig prices its own.
        assert!(Prices::of("anthropic", model.id()).is_none());
        assert!(
            Prices::of_kin("anthropic", model.id()).is_none(),
            "rig has it"
        );
        let new = Prices::of_kin("anthropic", "claude-sonnet-5-99").unwrap();
        let spend = new.fill(Spend {
            input_tokens: Some(1_000_000),
            output_tokens: Some(0),
            ..Spend::default()
        });
        let (input, _) = crate::price_of("anthropic", "claude-sonnet-5-5").unwrap();
        assert_eq!(spend.cost_usd, Some(input), "as the newest Sonnet listed");
    }

    #[test]
    fn a_cost_is_worked_out_only_where_none_was_said() {
        let prices = Prices {
            input: 2.,
            cached: 0.2,
            output: 10.,
        };
        let spend = Spend {
            input_tokens: Some(1_000_000),
            cached_tokens: Some(500_000),
            output_tokens: Some(100_000),
            cost_usd: None,
        };
        let cost = prices.fill(spend).cost_usd.unwrap();
        assert!((cost - 2.1).abs() < 1e-9, "{cost}");
        let said = Spend {
            cost_usd: Some(0.5),
            ..spend
        };
        assert_eq!(prices.fill(said), said);
        assert_eq!(prices.fill(Spend::default()), Spend::default());
    }

    #[test]
    fn only_models_that_write_are_offered() {
        assert!(answers("gpt-4o") && answers("claude-sonnet-5-5"));
        assert!(!answers("text-embedding-3-small") && !answers("openai/whisper-1"));
        assert!(answers("qwen3.5:9b") && !answers("all-minilm:latest") && !answers("bge-m3"));
    }
}
