//! The app's side of the AI gateway: where a provider's key is read from,
//! and the check that runs before anything is saved. All of it runs on the
//! IO thread; a key is read from the Keychain there, handed to rig, and
//! never kept in a view.

use std::future::Future;
use std::sync::Arc;

use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

use sequelizer_ai::{
    Cause, Checked, Conversation, Credential, Gateway, ModelRef, Route, Stepped, Tool, Trouble,
    Turn,
};
use sequelizer_store::KeyFrom;

use crate::io::Io;
use crate::secrets::Secrets;

/// The longest a check may take before it counts as failed: long enough
/// for a cold local model to load, short enough not to look stuck.
const CHECK_TIMEOUT: Duration = Duration::from_secs(45);

/// Where a key comes from for one request.
#[derive(Debug)]
pub enum Key {
    /// Typed in, not yet saved: it is saved only once the check passes.
    Typed(Box<str>),
    /// Saved in the Keychain under the vendor.
    Keychain,
    /// The vendor's usual environment variable.
    Environment,
    /// None needed.
    None,
}

impl Key {
    /// Where the key will be read from once saved.
    pub const fn kept(&self) -> KeyFrom {
        match self {
            Self::Typed(_) | Self::Keychain => KeyFrom::Keychain,
            Self::Environment => KeyFrom::Environment,
            Self::None => KeyFrom::None,
        }
    }

    /// The key for a provider that is set up.
    pub const fn from_kept(kept: KeyFrom) -> Self {
        match kept {
            KeyFrom::Keychain => Self::Keychain,
            KeyFrom::Environment => Self::Environment,
            KeyFrom::None => Self::None,
        }
    }
}

/// A check that failed, told as the screen tells it.
fn trouble(said: impl Into<Box<str>>, fix: impl Into<Box<str>>) -> Trouble {
    Trouble::new(said, fix)
}

/// Reads the key on the IO thread's blocking pool.
async fn credential(vendor: &'static str, key: Key) -> Result<Credential, Trouble> {
    match key {
        Key::Typed(key) => Ok(Credential::key(String::from(key))),
        Key::Environment => Ok(Credential::Environment),
        Key::None => Ok(Credential::None),
        Key::Keychain => {
            let read = tokio::task::spawn_blocking(move || Secrets::AI.get(vendor));
            match read.await {
                Ok(Ok(Some(key))) => Ok(Credential::key(String::from(key))),
                Ok(Ok(None)) => Err(trouble(
                    concat!("No key in ", crate::secrets::store_name!()),
                    concat!(
                        "Its key was removed from ",
                        crate::secrets::store_name!(),
                        ". Paste it again."
                    ),
                )
                .because(Cause::Key)),
                Ok(Err(error)) => Err(trouble(
                    error.to_string(),
                    concat!(
                        "Sequelizer couldn't read ",
                        crate::secrets::store_name!(),
                        ". Paste the key again."
                    ),
                )
                .because(Cause::Key)),
                Err(_) => Err(trouble("The check was stopped", "")),
            }
        }
    }
}

/// Sends the check's one tiny request to `model` (`vendor/model`), with
/// the key from `key`, at `address` or the vendor's usual one.
pub fn check(
    io: &Io,
    vendor: &'static str,
    model: &str,
    key: Key,
    address: Option<Box<str>>,
) -> impl Future<Output = Result<Checked, Trouble>> + use<> {
    let model = ModelRef::parse(model);
    let task = io.spawn(async move {
        let route = Route::Catalog(model.map_err(|error| error.trouble(vendor))?);
        let credential = credential(vendor, key).await?;
        let gateway = Gateway::connect_at(&route, credential, address.as_deref())
            .map_err(|error| error.trouble(vendor))?;
        match tokio::time::timeout(CHECK_TIMEOUT, gateway.check()).await {
            Ok(checked) => checked.map_err(|error| error.trouble(vendor)),
            Err(_) => Err(trouble(
                format!("No answer in {} s", CHECK_TIMEOUT.as_secs()),
                format!(
                    "{} didn't answer in time. Check this Mac's network, or try again.",
                    sequelizer_ai::display_name(vendor)
                ),
            )
            .because(Cause::Slow)),
        }
    });
    async move {
        task.await
            .unwrap_or_else(|_| Err(trouble("The check was stopped", "")))
    }
}

/// The longest one step of an answer may take: a slow model writing a long
/// reply, not a stuck one.
const STEP_TIMEOUT: Duration = Duration::from_secs(120);

/// The most a reply may run to: the assistant answers briefly.
const STEP_TOKENS: u64 = 1_500;

/// The vendor's own name for `model` (`vendor/model`), as rig's catalog
/// spells it: the Keychain is asked under that name.
pub fn vendor_of(model: &str) -> Option<&'static str> {
    let (vendor, _) = model.split_once('/')?;
    sequelizer_ai::providers()
        .map(sequelizer_ai::ProviderInfo::vendor)
        .find(|known| *known == vendor)
}

/// Connects the model `model` (`vendor/model`), reading its key on the IO
/// thread. Nothing is sent until a step.
pub fn connect(
    io: &Io,
    model: &str,
    key: Key,
    address: Option<Box<str>>,
) -> impl Future<Output = Result<Arc<Gateway>, Trouble>> + use<> {
    let vendor = vendor_of(model);
    let model = ModelRef::parse(model);
    let task = io.spawn(async move {
        let vendor = vendor.ok_or_else(|| {
            trouble("Unknown provider", "Pick another model in Settings › AI.")
                .because(Cause::Model)
        })?;
        let route = Route::Catalog(model.map_err(|error| error.trouble(vendor))?);
        let credential = credential(vendor, key).await?;
        Gateway::connect_at(&route, credential, address.as_deref())
            .map(Arc::new)
            .map_err(|error| error.trouble(vendor))
    });
    async move {
        task.await
            .unwrap_or_else(|_| Err(trouble("Connecting was stopped", "")))
    }
}

/// Sends `conversation` once and hands it back with what the model said.
/// The conversation travels to the IO thread and back: no copy of it is
/// kept while the step runs. With `heard`, the reply streams: its words
/// are sent there as they arrive.
pub fn step(
    io: &Io,
    gateway: &Arc<Gateway>,
    vendor: &'static str,
    conversation: Conversation,
    (preamble, tools): (Arc<str>, Arc<[Tool]>),
    heard: Option<UnboundedSender<Box<str>>>,
) -> impl Future<Output = (Option<Conversation>, Result<Stepped, Trouble>)> + use<> {
    let gateway = Arc::clone(gateway);
    let task = io.spawn(async move {
        let mut conversation = conversation;
        let turn = Turn {
            preamble: &preamble,
            tools: &tools,
            max_tokens: STEP_TOKENS,
        };
        let stepping = async {
            match &heard {
                Some(heard) => {
                    gateway
                        .step_streaming(&mut conversation, turn, |fragment| {
                            // A panel closed mid-answer reads no more; the
                            // step still ends, to be counted.
                            heard.send(fragment.into()).ok();
                        })
                        .await
                }
                None => gateway.step(&mut conversation, turn).await,
            }
        };
        let stepped = match tokio::time::timeout(STEP_TIMEOUT, stepping).await {
            Ok(stepped) => stepped.map_err(|error| error.trouble(vendor)),
            Err(_) => Err(trouble(
                format!("No answer in {} s", STEP_TIMEOUT.as_secs()),
                "The model didn't answer in time. Try again, or pick a faster model in Settings › AI.",
            )
            .because(Cause::Slow)),
        };
        (conversation, stepped)
    });
    async move {
        match task.await {
            Ok((conversation, stepped)) => (Some(conversation), stepped),
            Err(_) => (None, Err(trouble("The answer was stopped", ""))),
        }
    }
}

/// The models a local Ollama server has pulled, or why it didn't answer.
/// Asked only while the settings window is open.
pub fn local_models(
    io: &Io,
    address: Option<Box<str>>,
) -> impl Future<Output = Result<Vec<sequelizer_ai::LocalModel>, Trouble>> + use<> {
    let task = io.spawn(async move {
        // A server that is running answers at once; one that isn't refuses
        // at once. Two seconds covers a busy one.
        match tokio::time::timeout(
            Duration::from_secs(2),
            sequelizer_ai::ollama_models(address.as_deref()),
        )
        .await
        {
            Ok(listed) => listed.map_err(|error| error.trouble("ollama")),
            Err(_) => Err(trouble("No answer in 2 s", "Ollama isn't answering.")),
        }
    });
    async move {
        task.await
            .unwrap_or_else(|_| Err(trouble("The look was stopped", "")))
    }
}

/// Saves a key that passed its check, on the IO thread's blocking pool.
pub fn keep_key(
    io: &Io,
    vendor: &'static str,
    key: Box<str>,
) -> impl Future<Output = Result<(), Trouble>> + use<> {
    let task = io.blocking(move || Secrets::AI.set(vendor, &key));
    async move {
        match task.await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(trouble(
                error.to_string(),
                concat!(
                    "The key passed its check but ",
                    crate::secrets::store_name!(),
                    " refused to keep it. Nothing was saved."
                ),
            )),
            _ => Err(trouble("Saving was stopped", "Nothing was saved.")),
        }
    }
}

/// Removes a provider's key from the Keychain. A key that was never there
/// is not an error.
pub fn forget_key(
    io: &Io,
    vendor: &'static str,
) -> impl Future<Output = Result<(), Trouble>> + use<> {
    let task = io.blocking(move || Secrets::AI.delete(vendor));
    async move {
        match task.await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(trouble(
                error.to_string(),
                concat!("The key is still in ", crate::secrets::store_name!(), "."),
            )),
            _ => Err(trouble("Removing was stopped", "")),
        }
    }
}

/// Which environment variable holds a key for `vendor`, if one is set
/// (and not empty). Read from the app's own environment: an app opened
/// from Finder has no shell variables, one opened from a terminal does.
pub fn key_in_environment(vendor: &str) -> Option<&'static str> {
    sequelizer_ai::providers()
        .find(|provider| provider.vendor() == vendor)?
        .key_envs()
        .into_iter()
        .find(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}
