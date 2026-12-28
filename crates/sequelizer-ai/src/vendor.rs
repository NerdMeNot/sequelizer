//! What the settings screen says about a vendor that rig doesn't: its name
//! for people, where its keys are made, and which group it is listed in.

/// How a provider is reached, which decides where it is listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    /// The best-known hosted APIs, each with a key from the provider.
    Popular,
    /// One address for many providers' models: an aggregator, or a server
    /// of the person's own.
    Gateway,
    /// A server on this Mac: no key, and nothing leaves the Mac.
    OnThisMac,
    /// The person's own cloud account.
    Cloud,
    /// Every other hosted API rig supports.
    More,
}

impl Group {
    /// The group's heading.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Popular => "Popular",
            Self::Gateway => "Many models, one address",
            Self::OnThisMac => "On this Mac",
            Self::Cloud => "Your company cloud",
            Self::More => "More",
        }
    }

    /// What every provider in the group needs.
    #[must_use]
    pub const fn note(self) -> &'static str {
        match self {
            Self::Popular | Self::More => "an API key from the provider",
            Self::Gateway => "an aggregator, or a server of your own",
            Self::OnThisMac => "no key, nothing leaves the Mac",
            Self::Cloud => "the models your company runs in its own account",
        }
    }
}

/// The vendors rig knows, as the screen names and groups them. A vendor rig
/// adds later is listed under More by its own id until it is named here.
const VENDORS: &[(&str, &str, Group, Option<&str>)] = &[
    (
        "anthropic",
        "Anthropic",
        Group::Popular,
        Some("console.anthropic.com › API keys"),
    ),
    (
        "openai",
        "OpenAI",
        Group::Popular,
        Some("platform.openai.com › API keys"),
    ),
    (
        "gcp.gemini",
        "Google Gemini",
        Group::Popular,
        Some("aistudio.google.com › Get API key"),
    ),
    (
        "openrouter",
        "OpenRouter",
        Group::Gateway,
        Some("openrouter.ai › Keys"),
    ),
    ("litellm", "LiteLLM", Group::Gateway, None),
    ("compatible", "Another server", Group::Gateway, None),
    ("ollama", "Ollama", Group::OnThisMac, None),
    ("lmstudio", "LM Studio", Group::OnThisMac, None),
    ("llamacpp", "llama.cpp server", Group::OnThisMac, None),
    ("aws_bedrock", "Amazon Bedrock", Group::Cloud, None),
    ("vertexai", "Google Vertex AI", Group::Cloud, None),
    (
        "azure.openai",
        "Azure OpenAI",
        Group::Cloud,
        Some("the Azure portal › your OpenAI resource › Keys and Endpoint"),
    ),
    (
        "deepseek",
        "DeepSeek",
        Group::More,
        Some("platform.deepseek.com › API keys"),
    ),
    (
        "mistral",
        "Mistral",
        Group::More,
        Some("console.mistral.ai › API keys"),
    ),
    (
        "groq",
        "Groq",
        Group::More,
        Some("console.groq.com › API keys"),
    ),
    ("xai", "xAI", Group::More, Some("console.x.ai › API keys")),
    (
        "together",
        "Together",
        Group::More,
        Some("api.together.ai › Settings › API keys"),
    ),
    (
        "perplexity",
        "Perplexity",
        Group::More,
        Some("perplexity.ai › Settings › API"),
    ),
    (
        "cohere",
        "Cohere",
        Group::More,
        Some("dashboard.cohere.com › API keys"),
    ),
    (
        "huggingface",
        "Hugging Face",
        Group::More,
        Some("huggingface.co › Settings › Access tokens"),
    ),
    ("moonshot", "Moonshot", Group::More, None),
    ("zai", "Z.ai", Group::More, None),
    ("minimax", "MiniMax", Group::More, None),
    ("hyperbolic", "Hyperbolic", Group::More, None),
    ("venice", "Venice", Group::More, None),
    ("mira", "Mira", Group::More, None),
    ("doubleword", "Doubleword", Group::More, None),
    ("xiaomimimo", "Xiaomi MiMo", Group::More, None),
    ("opencode", "OpenCode", Group::More, None),
    ("opencode-go", "OpenCode Go", Group::More, None),
];

fn entry(
    vendor: &str,
) -> Option<&'static (&'static str, &'static str, Group, Option<&'static str>)> {
    VENDORS.iter().find(|(id, ..)| *id == vendor)
}

/// The vendor's name for people, or its id when the table doesn't name it.
#[must_use]
pub fn display_name(vendor: &str) -> &str {
    entry(vendor).map_or(vendor, |(_, name, ..)| name)
}

/// Where the vendor is listed.
#[must_use]
pub fn group(vendor: &str) -> Group {
    entry(vendor).map_or(Group::More, |(_, _, group, _)| *group)
}

/// Where people make a key for it, written as a path through its site.
#[must_use]
pub fn key_page(vendor: &str) -> Option<&'static str> {
    entry(vendor).and_then(|(.., page)| *page)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers;

    #[test]
    fn every_provider_rig_knows_has_a_name() {
        let unnamed: Vec<&str> = providers()
            .map(crate::ProviderInfo::vendor)
            .filter(|vendor| entry(vendor).is_none())
            .collect();
        assert!(unnamed.is_empty(), "name these: {unnamed:?}");
    }

    #[test]
    fn an_unknown_vendor_is_listed_under_more_by_its_id() {
        assert_eq!(display_name("newcomer"), "newcomer");
        assert_eq!(group("newcomer"), Group::More);
        assert_eq!(key_page("newcomer"), None);
    }

    #[test]
    fn local_servers_are_on_this_mac() {
        assert_eq!(group("ollama"), Group::OnThisMac);
        assert_eq!(group("lmstudio"), Group::OnThisMac);
        assert_eq!(group("llamacpp"), Group::OnThisMac);
    }
}
