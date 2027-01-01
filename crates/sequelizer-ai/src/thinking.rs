//! Asking a model to show its thinking. Each provider has its own words
//! for it, and most send nothing unless asked: Claude leaves its thinking
//! blocks empty, OpenAI and Gemini leave theirs out.

use rig_core::catalog::Catalog;
use rig_core::completion::CompletionRequest;
use rig_core::completion::options::{Effort as Level, Reasoning};
use rig_core::providers::gemini::extension::GeminiOptions;
use rig_core::providers::openai::extension::{OpenAiOptions, ReasoningSummary};
use rig_core::serde_json::json;

use crate::ModelRef;

/// The tokens a model that thinks may use for it, over the reply's own.
/// Providers count both against one limit, so a reply held to its own
/// length would be cut short by the thinking before it.
const ROOM: u64 = 8_000;
/// The same on this Mac: with a step's reply, the 5,000 tokens `local.rs`
/// keeps free in the window it asks for.
const LOCAL_ROOM: u64 = 3_500;

/// How hard a model is asked to think over a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Effort {
    /// As its provider has it.
    #[default]
    Usual,
    /// The step is hard: a query is written.
    High,
    /// The step is plain: what was found is put in words.
    Low,
}

/// How a model's thinking is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Thinking {
    /// It doesn't think, or the catalog doesn't know it.
    None,
    /// It thinks, and shows it unasked or not at all.
    Unasked,
    /// On this Mac, where most think and no list says which: a little room,
    /// as each token of it takes the Mac's memory.
    Local,
    Claude,
    OpenAi,
    Gemini,
}

impl Thinking {
    pub(crate) fn of(model: &ModelRef) -> Self {
        if crate::server::thinks(model.vendor(), model.model()) {
            return Self::Unasked;
        }
        if crate::vendor::group(model.vendor()) == crate::vendor::Group::OnThisMac {
            return Self::Local;
        }
        let Ok(found) = Catalog::builtin().resolve(model.as_str()) else {
            return Self::None;
        };
        if !found.spec.reasoning.supported() {
            return Self::None;
        }
        // The catalog doesn't say so of every Claude that decides for itself
        // how much to think, but only those go up to `max`.
        let adaptive = found.spec.compat.adaptive_thinking
            || found
                .spec
                .reasoning
                .levels()
                .is_some_and(|levels| levels.contains(&Level::Max));
        match found.spec.provider.vendor() {
            "anthropic" if adaptive => Self::Claude,
            "openai" => Self::OpenAi,
            "gcp.gemini" => Self::Gemini,
            _ => Self::Unasked,
        }
    }

    /// The most tokens to allow for a reply of `reply` tokens.
    pub(crate) const fn room_for(self, reply: u64) -> u64 {
        match self {
            Self::None => reply,
            Self::Local => reply.saturating_add(LOCAL_ROOM),
            Self::Unasked | Self::Claude | Self::OpenAi | Self::Gemini => {
                reply.saturating_add(ROOM)
            }
        }
    }

    /// What a step at `effort` asks of the model. Only Claude is asked:
    /// the golden questions were measured on it alone, where more thinking
    /// over the query was worth its cost and over the summary wasn't.
    pub(crate) const fn at(self, effort: Effort) -> Option<Reasoning> {
        match (self, effort) {
            (Self::Claude, Effort::High) => Some(Reasoning::Effort(Level::High)),
            (Self::Claude, Effort::Low) => Some(Reasoning::Effort(Level::Low)),
            _ => None,
        }
    }

    /// `request`, asking for the thinking to be shown.
    pub(crate) fn shown(self, request: CompletionRequest) -> CompletionRequest {
        match self {
            Self::None | Self::Unasked | Self::Local => request,
            Self::Claude => request.additional_params(json!({
                "thinking": { "type": "adaptive", "display": "summarized" },
            })),
            Self::OpenAi => request.provider_option(
                OpenAiOptions::default().reasoning_summary(ReasoningSummary::Auto),
            ),
            Self::Gemini => {
                request.provider_option(GeminiOptions::default().include_thoughts(true))
            }
        }
    }

    /// Whether `error` is the provider refusing to show it: OpenAI does,
    /// to organisations it hasn't verified. The answer can do without.
    pub(crate) fn refused(self, error: &crate::Error) -> bool {
        self == Self::OpenAi && error.to_string().contains("summary")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(model: &str) -> Thinking {
        Thinking::of(&ModelRef::parse(model).unwrap())
    }

    #[test]
    fn each_provider_is_asked_in_its_own_words() {
        assert_eq!(of("anthropic/claude-sonnet-5-5"), Thinking::Claude);
        assert_eq!(of("anthropic/claude-haiku-5-5"), Thinking::Claude);
        assert_eq!(of("openai/gpt-5"), Thinking::OpenAi);
        assert_eq!(of("gcp.gemini/gemini-2.5-pro"), Thinking::Gemini);
        assert_eq!(of("openai/gpt-4o"), Thinking::None, "it doesn't think");
    }

    #[test]
    fn a_model_on_this_mac_has_room_to_think() {
        // Without it a reply was cut off mid-thought, and never came.
        for model in ["ollama/nobody-knows-it", "llamacpp/qwen3.5-9b"] {
            assert_eq!(of(model), Thinking::Local);
        }
        assert_eq!(Thinking::Local.room_for(1_500), 5_000);
    }

    #[test]
    fn a_claude_that_takes_no_adaptive_thinking_is_not_sent_it() {
        assert_eq!(of("anthropic/claude-haiku-4-5"), Thinking::Unasked);
    }

    #[test]
    fn thinking_has_room_of_its_own() {
        assert_eq!(Thinking::None.room_for(1_500), 1_500);
        assert_eq!(Thinking::Claude.room_for(1_500), 9_500);
    }
}
