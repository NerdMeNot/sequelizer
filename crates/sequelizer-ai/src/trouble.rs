//! A failure, told the way the settings screen tells it: the provider's own
//! words first, then what to do.

use rig_core::ProviderError;
use rig_core::providers::registry::ConnectError;
use rig_core::serde_json::Value;

use crate::{Error, key_page, server, vendor};

/// What came back, and what to do about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trouble {
    /// What the provider (or the network) said, as close to its own words
    /// as it gave them: `401 authentication_error: invalid x-api-key`.
    pub said: Box<str>,
    /// What to do, for a person. Empty when there is nothing to add.
    pub fix: Box<str>,
    /// What kind of failure it is: where it is put right, and whether
    /// asking again as it is may work.
    pub cause: Cause,
}

/// What kind of failure a [`Trouble`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Cause {
    /// Anything not told apart below.
    #[default]
    Other,
    /// The key is missing, refused, or can't be read.
    Key,
    /// The key works but the account has no credit left.
    Credit,
    /// Too many requests: the provider asked to wait.
    Busy,
    /// The provider doesn't serve this model.
    Model,
    /// Nothing answered: offline, a wrong address, a local server stopped.
    Unreachable,
    /// The provider answered with a failure of its own (5xx).
    Down,
    /// What was sent is longer than the model takes.
    TooLong,
    /// No answer in the time allowed.
    Slow,
    /// The model answered, with an error of its own.
    Answer,
    /// The month's limit the person set is reached: nothing was asked.
    Limit,
}

impl Cause {
    /// Asking again, as it is, may well work: the failure was passing.
    #[must_use]
    pub const fn passing(self) -> bool {
        matches!(
            self,
            Self::Busy | Self::Unreachable | Self::Down | Self::Slow | Self::Answer
        )
    }
}

impl Trouble {
    /// A failure told in these words, of no particular kind.
    #[must_use]
    pub fn new(said: impl Into<Box<str>>, fix: impl Into<Box<str>>) -> Self {
        Self {
            said: said.into(),
            fix: fix.into(),
            cause: Cause::Other,
        }
    }

    /// The same, of kind `cause`.
    #[must_use]
    pub fn because(self, cause: Cause) -> Self {
        Self { cause, ..self }
    }
}

impl Error {
    /// This failure, told for `vendor` (its id, such as `anthropic`).
    #[must_use]
    pub fn trouble(&self, vendor: &str) -> Trouble {
        let name = vendor::display_name(vendor);
        match self {
            Self::MalformedReference { .. } | Self::Unserved => {
                Trouble::new(self.to_string(), "").because(Cause::Model)
            }
            Self::Connect(error) => connect(error, vendor, name),
            Self::Provider(error) => provider(error, vendor, name),
            Self::Turn(said) => Trouble::new(
                Box::clone(said),
                "The model answered with an error of its own. Try again, or pick another model.",
            )
            .because(Cause::Answer),
        }
    }
}

fn connect(error: &ConnectError, vendor: &str, name: &str) -> Trouble {
    let said: Box<str> = error.to_string().into();
    if said.contains("variables") || said.contains("key") {
        let fix = match key_page(vendor) {
            Some(page) => format!("Paste a key from {page}."),
            None => format!("Paste a key from {name}."),
        };
        Trouble::new(said, fix).because(Cause::Key)
    } else {
        Trouble::new(said, "")
    }
}

fn provider(error: &ProviderError, vendor: &str, name: &str) -> Trouble {
    let status = error.provider_response_status().map(|s| s.as_u16());
    let body = error.provider_response_body().unwrap_or_default();
    let (code, message) = envelope(body);
    let said = match (status, code.as_deref(), message.as_deref()) {
        (Some(status), Some(code), Some(message)) => format!("{status} {code}: {message}"),
        (Some(status), None, Some(message)) | (Some(status), Some(message), None) => {
            format!("{status} {message}")
        }
        // Some servers' bodies already start with the status.
        (Some(status), None, None) if first_line(body).starts_with(&status.to_string()) => {
            first_line(body).to_owned()
        }
        (Some(status), None, None) if !body.trim().is_empty() => {
            format!("{status} {}", first_line(body))
        }
        _ => {
            let said = error.to_string();
            crate::cloud::unsaid(vendor, &said).map_or(said, str::to_owned)
        }
    };
    let lower = said.to_lowercase();
    let local = server::is_theirs(vendor);
    let (cause, fix) = if let Some((cause, fix)) = crate::cloud::refusal(vendor, status, &lower) {
        (cause, fix.to_owned())
    } else if local && lower.contains("tool") && status.is_some() {
        (Cause::Model, no_tools(vendor).to_owned())
    } else if matches!(error, ProviderError::InvalidAuthentication(_))
        || matches!(status, Some(401 | 403))
    {
        let fix = match key_page(vendor) {
            Some(page) => format!(
                "{name} did not accept this key. Copy it again from {page} (keys are shown once), or check it isn't a revoked one."
            ),
            None => format!(
                "{name} did not accept this key. Copy it again, or check it isn't a revoked one."
            ),
        };
        (Cause::Key, fix)
    } else if too_long(&lower) {
        (Cause::TooLong, longer(vendor).to_owned())
    } else if lower.contains("quota") || lower.contains("credit") || lower.contains("billing") {
        (
            Cause::Credit,
            format!("The key works, but the account has no credit left. Add credit with {name}."),
        )
    } else if status == Some(429) {
        let wait = error
            .provider_response_headers()
            .and_then(|h| h.get("retry-after"))
            .and_then(|v| v.to_str().ok())
            .map_or_else(String::new, |secs| format!(" It asked for {secs} s."));
        (
            Cause::Busy,
            format!("Too many requests right now: wait a moment and try again.{wait}"),
        )
    } else if status == Some(404) && local && !lower.contains("model") {
        (
            Cause::Unreachable,
            format!(
                "Something answered at that address, but not as {name} does. Check the address, or that {name} is what's running there."
            ),
        )
    } else if status == Some(404) {
        (
            Cause::Model,
            format!("{name} doesn't serve this model to this key. Pick another model."),
        )
    } else if status.is_none() && local {
        (
            Cause::Unreachable,
            format!("{name} isn't answering. Start it, or change the address."),
        )
    } else if status.is_none() {
        (
            Cause::Unreachable,
            format!(
                "{name} couldn't be reached. Check this Mac's network, or the address if you changed it."
            ),
        )
    } else if status.is_some_and(|s| s >= 500) {
        (
            Cause::Down,
            format!("{name} had a problem of its own. Try again in a minute."),
        )
    } else {
        (Cause::Other, String::new())
    };
    Trouble::new(said, fix).because(cause)
}

/// What to do where a model of `vendor`, on the person's own server, was
/// refused the tools it was given.
fn no_tools(vendor: &str) -> &'static str {
    match vendor {
        "llamacpp" => {
            "The assistant reads your database through tools. Start llama-server with --jinja, and with a model that can call them."
        }
        "ollama" => {
            "This model can't call tools, and the assistant reads your database through them. Pick one that can, such as qwen3.5:9b."
        }
        _ => {
            "This model can't call tools, and the assistant reads your database through them. Pick one that can."
        }
    }
}

/// What to do where more was sent than a model takes.
fn longer(vendor: &str) -> &'static str {
    match vendor {
        server::LM_STUDIO => {
            "More was sent than the model was loaded to read. In LM Studio, load it again with a context length of 16,000 or more."
        }
        "llamacpp" => {
            "More was sent than the model was loaded to read. Start llama-server with a longer context: -c 16384."
        }
        _ => {
            "More was sent than this model takes at once. Start a new conversation, or pick a model with a longer context."
        }
    }
}

/// Whether a provider's words say the request was longer than the model's
/// context: providers each say it their own way.
fn too_long(lower: &str) -> bool {
    [
        "context length",
        "context_length",
        "context window",
        "context size",
        "maximum context",
        "prompt is too long",
        "too many tokens",
        "input is too long",
    ]
    .iter()
    .any(|words| lower.contains(words))
}

/// The error's type (or code) and message from a provider's JSON reply.
/// Providers put them in different places; these cover the common ones:
/// `{"error": {"type"|"code", "message"}}` and `{"error": "…"}`.
fn envelope(body: &str) -> (Option<String>, Option<String>) {
    let Ok(json) = rig_core::serde_json::from_str::<Value>(body) else {
        return (None, None);
    };
    let error = json.get("error").unwrap_or(&json);
    if let Some(text) = error.as_str() {
        return (None, Some(text.to_owned()));
    }
    let text = |key: &str| error.get(key).and_then(Value::as_str).map(str::to_owned);
    let code = text("type")
        .filter(|t| t != "error")
        .or_else(|| text("code"))
        .or_else(|| text("status"));
    (code, text("message"))
}

/// A body's first line, cut to a length a screen can show.
fn first_line(body: &str) -> &str {
    let line = body.trim().lines().next().unwrap_or_default();
    match line.char_indices().nth(160) {
        Some((at, _)) => line.get(..at).unwrap_or(line),
        None => line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_anthropic_and_openai_envelopes() {
        let anthropic = r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#;
        assert_eq!(
            envelope(anthropic),
            (
                Some("authentication_error".into()),
                Some("invalid x-api-key".into())
            )
        );
        let openai = r#"{"error":{"message":"You exceeded your current quota","type":"insufficient_quota","code":"insufficient_quota"}}"#;
        assert_eq!(
            envelope(openai),
            (
                Some("insufficient_quota".into()),
                Some("You exceeded your current quota".into())
            )
        );
        assert_eq!(
            envelope(r#"{"error":"model not found"}"#),
            (None, Some("model not found".into()))
        );
        assert_eq!(envelope("<html>bad gateway</html>"), (None, None));
    }

    #[test]
    fn a_refused_key_says_where_to_get_another() {
        let error = Error::from(ProviderError::from_http_response(
            rig_core::http_client::StatusCode::UNAUTHORIZED,
            r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#,
        ));
        let trouble = error.trouble("anthropic");
        assert_eq!(
            &*trouble.said,
            "401 authentication_error: invalid x-api-key"
        );
        assert!(
            trouble.fix.contains("console.anthropic.com"),
            "{}",
            trouble.fix
        );
    }

    /// What the servers on a Mac say, and what a person can do about it.
    #[test]
    fn a_local_model_that_cannot_do_it_says_what_would() {
        let told = |vendor: &str, status: u16, body: &'static str| {
            let status = rig_core::http_client::StatusCode::from_u16(status).unwrap();
            Error::from(ProviderError::from_http_response(status, body)).trouble(vendor)
        };
        let gemma = told(
            "ollama",
            400,
            r#"{"error":"registry.ollama.ai/library/gemma3:4b does not support tools"}"#,
        );
        assert_eq!(gemma.cause, Cause::Model);
        assert!(gemma.fix.contains("qwen3.5:9b"), "{}", gemma.fix);
        let long = told(
            "llamacpp",
            400,
            r#"{"error":{"message":"the request exceeds the available context size","type":"exceed_context_size_error"}}"#,
        );
        assert_eq!(long.cause, Cause::TooLong);
        assert!(long.fix.contains("-c 16384"), "{}", long.fix);
    }

    #[test]
    fn no_credit_is_not_a_bad_key() {
        let error = Error::from(ProviderError::from_http_response(
            rig_core::http_client::StatusCode::TOO_MANY_REQUESTS,
            r#"{"error":{"message":"You exceeded your current quota","type":"insufficient_quota"}}"#,
        ));
        let trouble = error.trouble("openai");
        assert!(
            trouble.said.starts_with("429 insufficient_quota"),
            "{}",
            trouble.said
        );
        assert!(trouble.fix.contains("no credit"), "{}", trouble.fix);
    }

    #[test]
    fn a_body_that_is_not_json_is_shown_cut_short() {
        let body = "x".repeat(500);
        let error = Error::from(ProviderError::from_http_response(
            rig_core::http_client::StatusCode::BAD_GATEWAY,
            body,
        ));
        let trouble = error.trouble("openai");
        assert_eq!(trouble.said.len(), "502 ".len() + 160);
        assert!(trouble.fix.contains("problem of its own"));
    }

    #[test]
    fn a_local_server_that_does_not_answer_says_start_it() {
        let error = Error::from(ProviderError::Provider("connection refused".into()));
        let trouble = error.trouble("ollama");
        assert!(trouble.fix.contains("Start it"), "{}", trouble.fix);
    }

    #[test]
    fn a_404_on_this_mac_is_the_wrong_server_not_the_wrong_model() {
        let not_found = || {
            Error::from(ProviderError::from_http_response(
                rig_core::http_client::StatusCode::NOT_FOUND,
                "404 page not found",
            ))
        };
        let local = not_found().trouble("llamacpp");
        assert_eq!(&*local.said, "404 page not found");
        assert!(local.fix.contains("Something answered"), "{}", local.fix);
        let cloud = not_found().trouble("openai");
        assert!(cloud.fix.contains("Pick another model"), "{}", cloud.fix);
    }

    #[test]
    fn a_conversation_too_long_for_the_model_says_start_afresh() {
        let error = Error::from(ProviderError::from_http_response(
            rig_core::http_client::StatusCode::BAD_REQUEST,
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 210000 tokens > 200000 maximum"}}"#,
        ));
        let trouble = error.trouble("anthropic");
        assert_eq!(trouble.cause, Cause::TooLong);
        assert!(trouble.fix.contains("new conversation"), "{}", trouble.fix);
        assert!(!trouble.cause.passing());
    }

    #[test]
    fn each_failure_says_what_kind_it_is() {
        use rig_core::http_client::StatusCode;
        let status = |code, body: &str| {
            Error::from(ProviderError::from_http_response(code, body.to_owned()))
                .trouble("openai")
                .cause
        };
        assert_eq!(status(StatusCode::UNAUTHORIZED, "{}"), Cause::Key);
        assert_eq!(status(StatusCode::TOO_MANY_REQUESTS, "{}"), Cause::Busy);
        assert_eq!(status(StatusCode::NOT_FOUND, "{}"), Cause::Model);
        assert_eq!(status(StatusCode::BAD_GATEWAY, "{}"), Cause::Down);
        let offline = Error::from(ProviderError::Provider("connection refused".into()));
        assert_eq!(offline.trouble("openai").cause, Cause::Unreachable);
        assert!(Cause::Busy.passing() && Cause::Unreachable.passing());
        assert!(!Cause::Key.passing() && !Cause::Credit.passing());
    }
}
