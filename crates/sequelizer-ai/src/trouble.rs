//! A failure, told the way the settings screen tells it: the provider's own
//! words first, then what to do.

use rig_core::ProviderError;
use rig_core::providers::registry::ConnectError;
use rig_core::serde_json::Value;

use crate::{Error, key_page, vendor};

/// What came back, and what to do about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trouble {
    /// What the provider (or the network) said, as close to its own words
    /// as it gave them: `401 authentication_error: invalid x-api-key`.
    pub said: Box<str>,
    /// What to do, for a person. Empty when there is nothing to add.
    pub fix: Box<str>,
}

impl Error {
    /// This failure, told for `vendor` (its id, such as `anthropic`).
    #[must_use]
    pub fn trouble(&self, vendor: &str) -> Trouble {
        let name = vendor::display_name(vendor);
        match self {
            Self::MalformedReference { .. } => Trouble {
                said: self.to_string().into(),
                fix: "".into(),
            },
            Self::Connect(error) => connect(error, vendor, name),
            Self::Provider(error) => provider(error, vendor, name),
            Self::Turn(said) => Trouble {
                said: Box::clone(said),
                fix:
                    "The model answered with an error of its own. Try again, or pick another model."
                        .into(),
            },
        }
    }
}

fn connect(error: &ConnectError, vendor: &str, name: &str) -> Trouble {
    let said: Box<str> = error.to_string().into();
    let fix = if said.contains("variables") || said.contains("key") {
        match key_page(vendor) {
            Some(page) => format!("Paste a key from {page}."),
            None => format!("Paste a key from {name}."),
        }
    } else {
        String::new()
    };
    Trouble {
        said,
        fix: fix.into(),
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
        _ => error.to_string(),
    };
    let lower = said.to_lowercase();
    let local = vendor::group(vendor) == vendor::Group::OnThisMac;
    let fix = if matches!(error, ProviderError::InvalidAuthentication(_))
        || matches!(status, Some(401 | 403))
    {
        match key_page(vendor) {
            Some(page) => format!(
                "{name} did not accept this key. Copy it again from {page} (keys are shown once), or check it isn't a revoked one."
            ),
            None => format!(
                "{name} did not accept this key. Copy it again, or check it isn't a revoked one."
            ),
        }
    } else if lower.contains("quota") || lower.contains("credit") || lower.contains("billing") {
        format!("The key works, but the account has no credit left. Add credit with {name}.")
    } else if status == Some(429) {
        let wait = error
            .provider_response_headers()
            .and_then(|h| h.get("retry-after"))
            .and_then(|v| v.to_str().ok())
            .map_or_else(String::new, |secs| format!(" It asked for {secs} s."));
        format!("Too many requests right now: wait a moment and check again.{wait}")
    } else if status == Some(404) && local {
        format!(
            "Something answered at that address, but not as {name} does. Check the address, or that {name} is what's running there."
        )
    } else if status == Some(404) {
        format!("{name} doesn't serve this model to this key. Pick another model.")
    } else if status.is_none() && local {
        format!("{name} isn't answering. Start it, or change the address.")
    } else if status.is_none() {
        format!(
            "{name} couldn't be reached. Check this Mac's network, or the address if you changed it."
        )
    } else if status.is_some_and(|s| s >= 500) {
        format!("{name} had a problem of its own. Try again in a minute.")
    } else {
        String::new()
    };
    Trouble {
        said: said.into(),
        fix: fix.into(),
    }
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
}
