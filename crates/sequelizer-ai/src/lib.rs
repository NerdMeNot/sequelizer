//! Sequelizer's AI gateway.
//!
//! Every model rig's catalog knows is reached the same way: a [`Route`] names
//! the model, a [`Credential`] says where its key comes from, and
//! [`Gateway::connect`] returns one handle whose [`Gateway::ask`] sends a
//! request. With the `bedrock` feature, Amazon Bedrock is one more route.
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

mod credential;
mod error;
mod gateway;
mod providers;
mod route;

pub use credential::Credential;
pub use error::Error;
pub use gateway::{Answer, Ask, Gateway, Spend};
pub use providers::{ModelInfo, ProviderInfo, models, providers};
pub use route::{ModelRef, Route};

#[cfg(feature = "bedrock")]
pub use route::BedrockRoute;
