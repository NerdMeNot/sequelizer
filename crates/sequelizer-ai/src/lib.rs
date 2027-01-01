//! Sequelizer's AI gateway.
//!
//! Every model rig's catalog knows is reached the same way: a [`Route`] names
//! the model, a [`Credential`] says where its key comes from, and
//! [`Gateway::connect`] returns one handle whose [`Gateway::ask`] sends a
//! request. A model in a cloud account ([`Account`]) is named the same way; Amazon
//! Bedrock is there with the `bedrock` feature.
//!
//! Nothing here touches the network until [`Gateway::ask`] is awaited, and no
//! runtime is started: the caller owns the executor.
//!
//! ```no_run
//! use sequelizer_ai::{Ask, Credential, Gateway, ModelRef, Route};
//!
//! # async fn example() -> Result<(), sequelizer_ai::Error> {
//! let route = Route::Catalog(ModelRef::parse("anthropic/claude-sonnet-5-5")?);
//! let gateway = Gateway::connect(&route, Credential::Environment)?;
//! let answer = gateway.ask(&Ask::new("Name three Postgres index types.")).await?;
//! # let _ = answer;
//! # Ok(())
//! # }
//! ```

mod check;
mod cloud;
mod conversation;
mod credential;
mod error;
mod gateway;
mod job;
mod local;
mod providers;
mod route;
mod server;
mod thinking;
mod tier;
mod trouble;
mod vendor;
mod written;

pub use check::{CHECK_PROMPT, Checked, check_model};
pub use cloud::{Account, BEDROCK, VERTEX, account_models, in_account};
pub use conversation::{Call, Conversation, Heard, Stepped, Tool, Turn, Unanswered};
pub use credential::Credential;
pub use error::Error;
pub use gateway::{Answer, Ask, Gateway, Spend};
pub use job::{ANSWERS, suggested_model};
pub use local::{LocalModel, ollama_models};
pub use providers::{ModelInfo, ProviderInfo, models, providers};
pub use route::{ModelRef, Route};
pub use server::{
    Lists, address_of, is_open, listed_as, lists, needs_address, served_models, usual_address,
};
pub use thinking::Effort;
pub use tier::{cheaper, price_of, short_names, times_less};
pub use trouble::{Cause, Trouble};
pub use vendor::{Group, display_name, group, key_page};

#[cfg(feature = "bedrock")]
pub use route::BedrockRoute;
