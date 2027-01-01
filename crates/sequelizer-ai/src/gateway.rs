use rig_core::DynModel;
use rig_core::catalog::Catalog;
use rig_core::completion::{CompletionRequest, CompletionResponse, Usage};
use rig_core::operation::Completion;
use rig_core::providers::registry::ConnectOptions;

use crate::local;
use crate::server::{self, Prices};
use crate::thinking::Thinking;
use crate::{Credential, Error, ModelRef, Route};

/// One request to the model. Borrows its text; the request rig sends is the
/// only owned copy.
#[derive(Debug, Clone, Copy)]
pub struct Ask<'a> {
    prompt: &'a str,
    preamble: Option<&'a str>,
    max_tokens: Option<u64>,
}

impl<'a> Ask<'a> {
    /// A request with no system preamble and the model's own output limit.
    #[must_use]
    pub fn new(prompt: &'a str) -> Self {
        Self {
            prompt,
            preamble: None,
            max_tokens: None,
        }
    }

    /// The system preamble: what the assistant is, and what the screen shows.
    #[must_use]
    pub fn with_preamble(self, preamble: &'a str) -> Self {
        Self {
            preamble: Some(preamble),
            ..self
        }
    }

    /// The most tokens the reply may use: the main cost and latency lever.
    #[must_use]
    pub fn with_max_tokens(self, max_tokens: u64) -> Self {
        Self {
            max_tokens: Some(max_tokens),
            ..self
        }
    }

    pub(crate) fn to_request(self) -> CompletionRequest {
        let request = CompletionRequest::new(self.prompt).max_tokens(self.max_tokens);
        match self.preamble {
            Some(preamble) => request.preamble(preamble),
            None => request,
        }
    }
}

/// What one answer used. Cost is rig's list-price estimate from its catalog,
/// or the provider's own figure; `None` for local models and unlisted ones.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Spend {
    pub input_tokens: Option<u64>,
    /// How many of `input_tokens` the provider had kept from the request
    /// before, at a fraction of their price.
    pub cached_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
}

impl From<&Usage> for Spend {
    fn from(usage: &Usage) -> Self {
        Self {
            input_tokens: usage.input_tokens,
            cached_tokens: usage.cached_input_tokens,
            output_tokens: usage.output_tokens,
            cost_usd: usage.cost.as_ref().map(|cost| cost.total),
        }
    }
}

/// The model's reply.
#[derive(Debug)]
pub struct Answer {
    pub text: String,
    pub spend: Spend,
}

impl TryFrom<CompletionResponse> for Answer {
    type Error = Error;

    fn try_from(response: CompletionResponse) -> Result<Self, Error> {
        match response.error {
            Some(error) => Err(Error::Turn(error.into_boxed_str())),
            None => Ok(Self {
                text: response.text(),
                spend: Spend::from(&response.usage),
            }),
        }
    }
}

/// A connected model. Cheap to hold: building it opens no socket, and the
/// HTTP client underneath is rig's shared one.
#[derive(Debug)]
pub struct Gateway {
    pub(crate) model: DynModel<Completion>,
    pub(crate) thinking: Thinking,
    /// Where the replies don't say what they cost and rig can't tell.
    pub(crate) prices: Option<Prices>,
    pub(crate) reach: Reach,
}

/// Whose the model's server is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reach {
    /// The provider's: the catalog says what each model can do.
    Hosted,
    /// The person's own: only asking tells whether a model takes tools.
    Theirs,
    /// Theirs too, and told with each request how much to read.
    Ollama,
}

impl Reach {
    fn of(vendor: &str) -> Self {
        if server::is_theirs(vendor) {
            Self::Theirs
        } else {
            Self::Hosted
        }
    }
}

impl Gateway {
    /// Build the model `route` names. Takes the credential by value so the
    /// key moves into rig instead of being copied.
    pub fn connect(route: &Route, credential: Credential) -> Result<Self, Error> {
        Self::connect_at(route, credential, None)
    }

    /// As [`Self::connect`], sending to `address` instead of the vendor's
    /// usual one: a company gateway, or a local server on another port.
    /// Bedrock has no address of its own; it ignores this.
    pub fn connect_at(
        route: &Route,
        credential: Credential,
        address: Option<&str>,
    ) -> Result<Self, Error> {
        match route {
            Route::Catalog(reference) => connect_catalog(reference, credential, address),
            #[cfg(feature = "bedrock")]
            Route::Bedrock(bedrock) => Ok(connect_bedrock(bedrock)),
        }
    }

    /// The model id the gateway sends requests to.
    #[must_use]
    pub fn model_id(&self) -> Option<&str> {
        self.model.id()
    }

    /// Send one request and wait for the whole reply.
    pub async fn ask(&self, ask: &Ask<'_>) -> Result<Answer, Error> {
        let response = self.model.call(self.fitted(ask.to_request())).await?;
        let answer = Answer::try_from(response)?;
        Ok(Answer {
            spend: self.priced(answer.spend),
            ..answer
        })
    }

    /// `request`, as the model's server needs it to read all of it.
    pub(crate) fn fitted(&self, request: CompletionRequest) -> CompletionRequest {
        match self.reach {
            Reach::Ollama => local::whole(request),
            Reach::Hosted | Reach::Theirs => request,
        }
    }

    /// `spend` with a cost, where one can be told.
    pub(crate) fn priced(&self, spend: Spend) -> Spend {
        match self.prices {
            Some(prices) => prices.fill(spend),
            None => spend,
        }
    }
}

fn connect_catalog(
    reference: &ModelRef,
    credential: Credential,
    address: Option<&str>,
) -> Result<Gateway, Error> {
    let (vendor, id) = (reference.vendor(), reference.model());
    if crate::in_account(vendor) {
        return crate::cloud::connect(reference, credential, address);
    }
    if vendor == "ollama" {
        return Ok(Gateway {
            model: local::connect_ollama(id, credential, address),
            // The catalog doesn't list what is pulled: some of it thinks.
            thinking: Thinking::Unasked,
            prices: None,
            reach: Reach::Ollama,
        });
    }
    let credential = match server::connect(vendor, id, credential, address) {
        Ok(model) => {
            return Ok(Gateway {
                model,
                thinking: Thinking::of(reference),
                prices: Prices::of(vendor, id),
                reach: Reach::of(vendor),
            });
        }
        // One of rig's own.
        Err(credential) => credential,
    };
    let address = address.map(|address| server::address_of(vendor, address));
    let options = match credential {
        Credential::Key(key) => ConnectOptions::new().api_key(key),
        Credential::Environment | Credential::None => ConnectOptions::new(),
    };
    let options = match address {
        Some(address) => options.base_url(address),
        None => options,
    };
    let model = Catalog::builtin().connect_with(reference.as_str(), options)?;
    Ok(Gateway {
        model,
        thinking: Thinking::of(reference),
        prices: Prices::of_kin(vendor, id),
        reach: Reach::of(vendor),
    })
}

#[cfg(feature = "bedrock")]
pub(crate) fn connect_bedrock(route: &crate::BedrockRoute) -> Gateway {
    use rig_bedrock::client::BedrockRuntime;

    let builder = BedrockRuntime::builder();
    let builder = match route.region.as_deref() {
        Some(region) => builder.region(region),
        None => builder,
    };
    let builder = match route.profile.as_deref() {
        Some(profile) => builder.profile_name(profile),
        None => builder,
    };
    Gateway {
        model: builder.build().completion(&*route.model_id).erase(),
        thinking: ModelRef::parse(&format!("{}/{}", crate::BEDROCK, route.model_id))
            .map_or(Thinking::None, |reference| Thinking::of(&reference)),
        prices: Prices::of_kin(crate::BEDROCK, &route.model_id),
        reach: Reach::Hosted,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connects_with_an_explicit_key_without_touching_the_network() {
        let route = Route::Catalog(ModelRef::parse("anthropic/claude-sonnet-5-5").unwrap());
        let gateway = Gateway::connect(&route, Credential::key("sk-ant-test")).unwrap();
        assert_eq!(gateway.model_id(), Some("claude-sonnet-5-5"));
    }

    #[test]
    fn connects_to_a_local_server_with_no_key() {
        let route = Route::Catalog(ModelRef::parse("ollama/qwen3:4b").unwrap());
        assert!(Gateway::connect(&route, Credential::None).is_ok());
    }

    #[test]
    fn connects_at_another_address_without_touching_the_network() {
        let route = Route::Catalog(ModelRef::parse("ollama/qwen3:8b").unwrap());
        let gateway =
            Gateway::connect_at(&route, Credential::None, Some("http://127.0.0.1:11435")).unwrap();
        assert_eq!(gateway.model_id(), Some("qwen3:8b"));
    }

    #[test]
    fn unknown_vendor_is_a_connect_error() {
        let route = Route::Catalog(ModelRef::parse("nobody/model-x").unwrap());
        assert!(matches!(
            Gateway::connect(&route, Credential::key("k")),
            Err(Error::Connect(_))
        ));
    }

    #[cfg(feature = "bedrock")]
    #[test]
    fn connects_to_bedrock_without_loading_aws_config() {
        let route = Route::Bedrock(crate::BedrockRoute {
            model_id: "us.anthropic.claude-sonnet-5-5".into(),
            region: Some("us-east-1".into()),
            profile: None,
        });
        let gateway = Gateway::connect(&route, Credential::None).unwrap();
        assert_eq!(gateway.model_id(), Some("us.anthropic.claude-sonnet-5-5"));
    }

    #[test]
    fn ask_builds_options_without_copying_the_prompt() {
        let ask = Ask::new("hi").with_preamble("be brief").with_max_tokens(64);
        assert_eq!(ask.prompt, "hi");
        assert_eq!(ask.preamble, Some("be brief"));
        assert_eq!(ask.max_tokens, Some(64));
    }
}
