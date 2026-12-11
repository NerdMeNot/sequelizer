//! Models served by a server on this Mac, as the server lists them. Read
//! only when the settings screen is open, never at launch.

use rig_core::providers::ollama::Ollama;
use rig_core::providers::ollama::wire::OllamaConfig;

use crate::Error;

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
    let config = match address {
        Some(address) => OllamaConfig::new().with_base_url(address),
        None => OllamaConfig::new(),
    };
    let client: Ollama = config.client();
    let listed = client.list_models().await?;
    Ok(listed
        .data
        .into_iter()
        .map(|model| LocalModel {
            id: model.id.into_boxed_str(),
            calls_tools: model.supports_tool_calls,
        })
        .collect())
}
