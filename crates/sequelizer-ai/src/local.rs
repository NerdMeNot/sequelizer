//! Models served by a server on this Mac, as the server lists them. Read
//! only when the settings screen is open, never at launch.

use rig_core::providers::ollama::Ollama;
use rig_core::providers::ollama::wire::OllamaConfig;

use rig_core::DynModel;
use rig_core::completion::CompletionRequest;
use rig_core::operation::Completion;
use rig_core::providers::ollama::extension::OllamaOptions;
use rig_core::serde_json::{self, json};

use crate::server::{address_of, answers};
use crate::{Credential, Error};

/// A model a local server has pulled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalModel {
    /// Its id, as requests name it: `qwen3:8b`.
    pub id: Box<str>,
    /// Whether it can call tools, when the server says.
    pub calls_tools: Option<bool>,
}

/// The models an Ollama server serves: the one at `address`, or at its
/// usual address (`http://localhost:11434`) when `None`.
pub async fn ollama_models(address: Option<&str>) -> Result<Vec<LocalModel>, Error> {
    let listed = ollama(Credential::None, address).list_models().await?;
    Ok(listed
        .data
        .into_iter()
        .filter(|model| answers(&model.id))
        .map(|model| LocalModel {
            id: model.id.into_boxed_str(),
            calls_tools: model.supports_tool_calls,
        })
        .collect())
}

fn ollama(credential: Credential, address: Option<&str>) -> Ollama {
    let config = OllamaConfig::new();
    let config = match address {
        Some(address) => config.with_base_url(address_of("ollama", address)),
        None => config,
    };
    match credential {
        Credential::Key(key) => config.with_api_key(key),
        Credential::Environment | Credential::None => config,
    }
    .client()
}

/// `model` on Ollama's own API, not the OpenAI one it also speaks: only
/// here can a request say how much the model may read at once.
pub(crate) fn connect_ollama(
    model: &str,
    credential: Credential,
    address: Option<&str>,
) -> DynModel<Completion> {
    ollama(credential, address).native_completion(model).erase()
}

/// How much a model may read at once, in tokens. Left to itself Ollama
/// takes 4,096 on most Macs and drops the start of anything longer without
/// a word: the tables it was told of. The least that fits is asked for,
/// since each token of it takes memory and a change loads the model again.
const WINDOWS: [u32; 3] = [16_384, 32_768, 65_536];
/// Room for the reply and the thinking before it.
const REPLY: usize = 5_000;

/// `request`, with room for all of it: longer than the longest window, it
/// is refused rather than cut.
pub(crate) fn whole(request: CompletionRequest) -> CompletionRequest {
    let mut size = Size(0);
    for message in &request.chat_history {
        // Counting can't fail, and a message that can't be written fails
        // as it is sent.
        serde_json::to_writer(&mut size, &**message).ok();
    }
    for tool in &request.tools {
        serde_json::to_writer(&mut size, &**tool).ok();
    }
    let window = window_for(size.0);
    request
        .provider_option(OllamaOptions::default().num_ctx(window))
        .additional_params(json!({ "truncate": false }))
}

/// The window for `bytes` of JSON, at three bytes a token: SQL and names
/// take more tokens than prose.
fn window_for(bytes: usize) -> u32 {
    let needed = bytes / 3 + REPLY;
    let [.., longest] = WINDOWS;
    WINDOWS
        .into_iter()
        .find(|window| usize::try_from(*window).is_ok_and(|window| window >= needed))
        .unwrap_or(longest)
}

/// Counts what is written, and keeps none of it.
struct Size(usize);

impl std::io::Write for Size {
    fn write(&mut self, written: &[u8]) -> std::io::Result<usize> {
        self.0 += written.len();
        Ok(written.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_least_window_that_fits_is_asked_for() {
        assert_eq!(window_for(0), 16_384);
        assert_eq!(window_for(30_000), 16_384);
        assert_eq!(window_for(40_000), 32_768);
        assert_eq!(window_for(150_000), 65_536);
        assert_eq!(window_for(usize::MAX), 65_536);
    }
}
