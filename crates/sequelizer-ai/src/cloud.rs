//! Models a company runs in its own cloud account: Amazon Bedrock and
//! Google Vertex AI. Neither has a key. AWS's is signed with a profile its
//! own tools keep; Google's takes the token `gcloud` gives.
//!
//! rig's catalog knows both clouds' models. Bedrock is spoken to by rig's
//! own crate. Vertex serves Gemini's and Claude's own APIs at other
//! addresses, so rig's wires for those are used as they are, and [`Vertex`]
//! readdresses each request on its way out.

use std::future::Future;

use rig_core::catalog::Catalog;
use rig_core::http_client::{
    self, Bytes, DynHttpClient, Error as HttpError, HeaderMap, HeaderValue, HttpClientExt,
    LazyBody, MultipartForm, Request, Response, StreamingResponse, Uri,
};
use rig_core::providers::registry::ConnectOptions;
use rig_core::serde_json::{self, Value, json};
use rig_core::wire::Secret;

use crate::gateway::Reach;
use crate::server::Prices;
use crate::thinking::Thinking;
use crate::trouble::Cause;
use crate::{Credential, Error, Gateway, ModelInfo, ModelRef, models};

/// Amazon Bedrock, as rig's catalog files it.
pub const BEDROCK: &str = "aws_bedrock";
/// Google Vertex AI, as rig's catalog files it.
pub const VERTEX: &str = "vertexai";

/// The clouds this build reaches.
pub(crate) const CLOUDS: &[&str] = if cfg!(feature = "bedrock") {
    &[BEDROCK, VERTEX]
} else {
    &[VERTEX]
};

/// Whether `vendor`'s models are run in the person's own cloud account.
#[must_use]
pub fn in_account(vendor: &str) -> bool {
    matches!(vendor, BEDROCK | VERTEX)
}

/// Whose account, and where in it: an AWS profile and a region, or a
/// Google project and a location.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Account<'a> {
    /// The profile, or the project; no profile is AWS's usual one.
    pub who: &'a str,
    /// The region, or the location.
    pub place: &'a str,
}

impl<'a> Account<'a> {
    /// Read back from what [`Self::written`] gave.
    #[must_use]
    pub fn read(written: &'a str) -> Self {
        // A profile's name may have a slash in it; a region's never does.
        let (who, place) = written.rsplit_once('/').unwrap_or(("", written));
        Self { who, place }
    }

    /// As it is kept, where another provider's address is.
    #[must_use]
    pub fn written(self) -> String {
        format!("{}/{}", self.who.trim(), self.place.trim())
    }

    /// Whether each part can be what it says: a region, a location or a
    /// project goes into the address asked.
    #[must_use]
    pub fn is_sound(self, vendor: &str) -> bool {
        let plain = |text: &str| {
            !text.is_empty()
                && text
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        };
        plain(self.place)
            && match vendor {
                // An old project may belong to a domain: "example.com:shop".
                VERTEX => {
                    let id = self.who.rsplit(':').next().unwrap_or_default();
                    let domain = self.who.strip_suffix(id).unwrap_or_default();
                    let domain = domain.trim_end_matches(':');
                    plain(id) && domain.split('.').all(|part| part.is_empty() || plain(part))
                }
                _ => true,
            }
    }
}

/// Every prefix Bedrock puts before a model's own name, for one that is
/// answered in several regions.
const SPREADS: [&str; 9] = [
    "us-gov.", "us.", "eu.", "apac.", "au.", "ca.", "in.", "jp.", "global.",
];

/// A Bedrock model's prefix, if it has one, and its maker's name for it.
pub(crate) fn spread(id: &str) -> (&str, &str) {
    SPREADS
        .iter()
        .find_map(|prefix| Some((*prefix, id.strip_prefix(prefix)?)))
        .unwrap_or(("", id))
}

/// The prefixes asked for in `region`, the nearest first. Newer models
/// answer only under one.
fn spreads_in(region: &str) -> &'static [&'static str] {
    let starts = |with: &str| region.starts_with(with);
    if starts("us-gov-") {
        &["us-gov.", ""]
    } else if starts("us-") {
        &["us.", "global.", ""]
    } else if starts("eu-") {
        &["eu.", "global.", ""]
    } else if starts("ca-") {
        &["ca.", "us.", "global.", ""]
    } else if starts("ap-northeast-1") || starts("ap-northeast-3") {
        &["jp.", "apac.", "global.", ""]
    } else if starts("ap-southeast-2") || starts("ap-southeast-4") {
        &["au.", "apac.", "global.", ""]
    } else if starts("ap-south-") {
        &["in.", "apac.", "global.", ""]
    } else if starts("ap-") {
        &["apac.", "global.", ""]
    } else {
        &["global.", ""]
    }
}

/// How a Vertex model is asked: by its maker's API.
fn maker_of(id: &str) -> Option<Maker> {
    if id.starts_with("claude-") {
        Some(Maker::Anthropic)
    } else if id.starts_with("gemini-") {
        Some(Maker::Google)
    } else {
        None
    }
}

/// Which come first: those that answer questions about a database best.
fn rank(id: &str) -> usize {
    ["claude", "gemini", "gpt", "nova"]
        .iter()
        .position(|family| id.contains(family))
        .unwrap_or(usize::MAX)
}

/// The models `vendor` can be asked for in the account written as
/// `address`: current ones that call tools, each once, under the name the
/// region answers to.
#[must_use]
pub fn account_models(vendor: &str, address: Option<&str>) -> Vec<ModelInfo<'static>> {
    let region = Account::read(address.unwrap_or_default()).place;
    let near = spreads_in(region);
    let current: Vec<ModelInfo<'static>> = models(vendor)
        .filter(|model| !model.deprecated() && model.calls_tools())
        .filter(|model| crate::server::answers(model.id()))
        .collect();
    let mut found: Vec<ModelInfo<'static>> = current
        .iter()
        .filter(|model| {
            if vendor == VERTEX {
                return maker_of(model.id()).is_some();
            }
            let (prefix, name) = spread(model.id());
            let nearest = near.iter().find(|prefix| {
                current.iter().any(|other| {
                    let (theirs, same) = spread(other.id());
                    theirs == **prefix && same == name
                })
            });
            nearest == Some(&prefix)
        })
        .copied()
        .collect();
    found.sort_by(|a, b| {
        (rank(a.id()).cmp(&rank(b.id()))).then_with(|| b.display_name().cmp(a.display_name()))
    });
    found
}

/// The model `reference` names, in the account written as `address`.
pub(crate) fn connect(
    reference: &ModelRef,
    credential: Credential,
    address: Option<&str>,
) -> Result<Gateway, Error> {
    let account = Account::read(address.unwrap_or_default());
    #[cfg(feature = "bedrock")]
    if reference.vendor() == BEDROCK {
        let some = |text: &str| (!text.is_empty()).then(|| text.into());
        return Ok(crate::gateway::connect_bedrock(&crate::BedrockRoute {
            model_id: reference.model().into(),
            region: some(account.place),
            profile: some(account.who),
        }));
    }
    vertex(reference, credential, account)
}

fn vertex(
    reference: &ModelRef,
    credential: Credential,
    account: Account<'_>,
) -> Result<Gateway, Error> {
    let id = reference.model();
    let maker = maker_of(id).ok_or(Error::Unserved)?;
    let Credential::Key(token) = credential else {
        return Err(Error::Unserved);
    };
    // Google writes a Claude's date after an @, and "default" for none.
    let own = id.trim_end_matches("@default").replace('@', "-");
    let known = ModelRef::parse(&format!("{}/{own}", maker.vendor()))?;
    let model = id.trim_end_matches("@default");
    through(Vertex::new(account, maker, model, &token)?, &known)
}

/// The model `known`, asked through `through`.
fn through(through: Vertex, known: &ModelRef) -> Result<Gateway, Error> {
    // The token goes in a header of `Vertex`'s own: rig is given no key.
    let options = ConnectOptions::new().api_key("unused").http(through);
    let model = Catalog::builtin().connect_with(known.as_str(), options)?;
    Ok(Gateway {
        model,
        thinking: Thinking::of(known),
        prices: Prices::of_kin(known.vendor(), known.model()),
        reach: Reach::Hosted,
    })
}

/// Whose API a Vertex model speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Maker {
    Google,
    Anthropic,
}

impl Maker {
    /// The vendor whose wire rig speaks to it.
    const fn vendor(self) -> &'static str {
        match self {
            Self::Google => "gcp.gemini",
            Self::Anthropic => "anthropic",
        }
    }
}

/// Sends what rig wrote for a maker's own API to that API on Vertex.
#[derive(Clone)]
struct Vertex {
    /// `https://…/publishers/<maker>/models/<model>`.
    model: Box<str>,
    maker: Maker,
    bearer: HeaderValue,
    http: DynHttpClient,
}

/// The version of Claude's API Vertex takes, named in the request itself.
const CLAUDE_VERSION: &str = "vertex-2023-10-16";

impl Vertex {
    fn new(account: Account<'_>, maker: Maker, model: &str, token: &Secret) -> Result<Self, Error> {
        let Account { who, place } = account;
        let host = match place {
            "global" => "aiplatform.googleapis.com".to_owned(),
            // Whole continents have a host of their own.
            "us" | "eu" => format!("aiplatform.{place}.rep.googleapis.com"),
            _ => format!("{place}-aiplatform.googleapis.com"),
        };
        let publisher = match maker {
            Maker::Google => "google",
            Maker::Anthropic => "anthropic",
        };
        let mut bearer = HeaderValue::from_str(&format!("Bearer {}", token.expose()))
            .map_err(|_| Error::Unserved)?;
        bearer.set_sensitive(true);
        Ok(Self {
            model: format!(
                "https://{host}/v1/projects/{who}/locations/{place}/publishers/{publisher}/models/{model}"
            )
            .into(),
            maker,
            bearer,
            http: rig_reqwest::shared(),
        })
    }

    /// `request` as Vertex takes it.
    fn readdressed(&self, request: Request<Bytes>) -> http_client::Result<Request<Bytes>> {
        let (mut parts, body) = request.into_parts();
        let (verb, body) = match self.maker {
            // ".../models/<model>:<verb>": the verb is Vertex's too.
            Maker::Google => {
                let asked = parts.uri.path_and_query().map_or("", |path| path.as_str());
                let (_, verb) = asked.rsplit_once(':').ok_or_else(unreadable)?;
                (verb.to_owned(), body)
            }
            Maker::Anthropic => claude(&body)?,
        };
        parts.uri =
            Uri::try_from(format!("{}:{verb}", self.model)).map_err(HttpError::permanent)?;
        self.signed(&mut parts.headers);
        Ok(Request::from_parts(parts, body))
    }

    /// Google's token in place of the maker's key.
    fn signed(&self, headers: &mut HeaderMap) {
        for theirs in [
            "x-goog-api-key",
            "x-api-key",
            "anthropic-version",
            "content-length",
        ] {
            headers.remove(theirs);
        }
        // The headers' own copy.
        headers.insert("authorization", self.bearer.clone());
    }
}

fn unreadable() -> HttpError {
    HttpError::permanent("the request isn't one Vertex AI takes")
}

/// Claude's request as Vertex takes it, and what is asked: the model goes
/// in the address, and the API's version in the body.
fn claude(body: &Bytes) -> http_client::Result<(String, Bytes)> {
    let mut asked: Value = serde_json::from_slice(body).map_err(HttpError::permanent)?;
    let fields = asked.as_object_mut().ok_or_else(unreadable)?;
    fields.remove("model");
    fields.insert("anthropic_version".to_owned(), json!(CLAUDE_VERSION));
    let streams = fields.get("stream") == Some(&Value::Bool(true));
    let verb = if streams {
        "streamRawPredict"
    } else {
        "rawPredict"
    };
    let body = serde_json::to_vec(&asked).map_err(HttpError::permanent)?;
    Ok((verb.to_owned(), body.into()))
}

impl HttpClientExt for Vertex {
    fn send(
        &self,
        request: Request<Bytes>,
    ) -> impl Future<Output = http_client::Result<Response<LazyBody>>> + Send + 'static {
        let request = self.readdressed(request);
        // Outlives this borrow; a cheap handle on the shared client.
        let http = self.http.clone();
        async move { http.send(request?).await }
    }

    fn send_multipart(
        &self,
        _: Request<MultipartForm>,
    ) -> impl Future<Output = http_client::Result<Response<LazyBody>>> + Send + 'static {
        std::future::ready(Err(unreadable()))
    }

    async fn send_streaming(
        &self,
        request: Request<Bytes>,
    ) -> http_client::Result<StreamingResponse> {
        self.http.send_streaming(self.readdressed(request)?).await
    }
}

/// What to say where a request to `vendor` never left, for which rig has
/// one sentence whatever the reason: `said`.
pub(crate) fn unsaid(vendor: &str, said: &str) -> Option<&'static str> {
    (vendor == BEDROCK && said.contains("Verify Internet connection or AWS keys")).then_some(UNSENT)
}

const UNSENT: &str = "Not signed in to AWS, or AWS can't be reached";

/// What a refusal by either cloud is about, and what a person does about
/// it; `None` where it is no different from any provider's. `said` is in
/// lower case.
pub(crate) fn refusal(
    vendor: &str,
    status: Option<u16>,
    said: &str,
) -> Option<(Cause, &'static str)> {
    let has = |words: &[&str]| words.iter().any(|word| said.contains(word));
    match (vendor, status) {
        (BEDROCK, _) if has(&["on-demand throughput", "inference profile"]) => Some((
            Cause::Model,
            "This model is only answered under a name that starts with where, such as eu. or global. Pick another, or type that name.",
        )),
        (BEDROCK, _)
            if has(&[
                "access to the model",
                "not authorized to perform",
                "use case details",
            ]) =>
        {
            Some((
                Cause::Model,
                "The sign-in works, but this account or login may not use this model. Whoever runs the account turns it on in Bedrock, and allows bedrock:InvokeModel and bedrock:InvokeModelWithResponseStream.",
            ))
        }
        (BEDROCK, None) if said == UNSENT.to_lowercase() => Some((
            Cause::Key,
            "See whether this works in a terminal: aws sts get-caller-identity. If the sign-in has run out, run: aws sso login. Add --profile and its name to either for a profile of its own.",
        )),
        (BEDROCK, _)
            if matches!(status, Some(401 | 403))
                || has(&["credential", "sso", "security token", "expired"]) =>
        {
            Some((
                Cause::Key,
                "AWS didn't let you in. Check the profile's name and, if it signs in through a browser, run in a terminal: aws sso login --profile <its name>",
            ))
        }
        (BEDROCK, Some(400 | 404))
            if has(&["model identifier", "model id", "could not resolve"]) =>
        {
            Some((
                Cause::Model,
                "Bedrock doesn't have this model in that region. Pick another, or change the region.",
            ))
        }
        (VERTEX, Some(401)) => Some((
            Cause::Key,
            "Google didn't accept the sign-in. In a terminal, run: gcloud auth login",
        )),
        (VERTEX, Some(403)) if has(&["has not been used", "is disabled", "service_disabled"]) => {
            Some((
                Cause::Key,
                "The Vertex AI API is off in this project. Whoever runs it turns it on with: gcloud services enable aiplatform.googleapis.com",
            ))
        }
        (VERTEX, Some(403)) => Some((
            Cause::Key,
            "The sign-in works, but this login may not use Vertex AI in this project. Check the project's id; whoever runs it can give the role roles/aiplatform.user.",
        )),
        (VERTEX, Some(404)) => Some((
            Cause::Model,
            "Vertex AI doesn't have this model there. Try the location global. A Claude must first be turned on in the project's Model Garden.",
        )),
        // Google calls being asked too often a quota.
        (VERTEX, Some(429)) => Some((
            Cause::Busy,
            "Too many requests for this project right now: wait a moment and try again.",
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(vendor: &str, address: &str) -> Vec<&'static str> {
        account_models(vendor, Some(address))
            .into_iter()
            .map(ModelInfo::id)
            .collect()
    }

    #[test]
    fn an_account_is_read_back_as_it_was_written() {
        for (who, place) in [("", "eu-west-1"), ("acme", "us-east-1"), ("a/b", "global")] {
            let account = Account { who, place };
            assert_eq!(Account::read(&account.written()), account);
        }
    }

    #[test]
    fn what_goes_into_an_address_can_only_be_a_name() {
        let sound = |vendor, who, place| Account { who, place }.is_sound(vendor);
        assert!(sound(VERTEX, "shop-314", "global"));
        assert!(sound(VERTEX, "example.com:shop", "europe-west4"));
        assert!(sound(BEDROCK, "", "eu-west-1"));
        assert!(sound(BEDROCK, "Acme Admin/x", "eu-west-1"));
        for (who, place) in [
            ("", "global"),
            ("shop", ""),
            ("shop", "evil.example/"),
            ("shop/../x", "global"),
            ("shop?x", "global"),
        ] {
            assert!(!sound(VERTEX, who, place), "{who} {place}");
        }
        assert!(!sound(BEDROCK, "", "EU West"));
    }

    #[test]
    fn a_region_is_offered_each_model_once_under_the_name_it_answers_to() {
        let europe = ids(BEDROCK, "/eu-west-1");
        assert!(
            europe.contains(&"eu.anthropic.claude-sonnet-5-5"),
            "{europe:?}"
        );
        assert!(!europe.iter().any(|id| id.starts_with("us.")));
        assert!(!europe.contains(&"global.anthropic.claude-sonnet-5-5"));
        assert!(!europe.contains(&"anthropic.claude-sonnet-5-5"));
        // Not in Europe alone, so wherever it is.
        assert!(europe.contains(&"global.anthropic.claude-fable-5-2"));
        assert!(ids(BEDROCK, "/us-east-1").contains(&"us.anthropic.claude-sonnet-5-5"));
        let names: std::collections::BTreeSet<&str> =
            europe.iter().map(|id| spread(id).1).collect();
        assert_eq!(names.len(), europe.len(), "{europe:?}");
        assert!(europe.first().is_some_and(|id| id.contains("claude")));
    }

    #[test]
    fn vertex_offers_what_it_can_be_asked_for() {
        let all = ids(VERTEX, "shop/global");
        assert!(all.contains(&"claude-sonnet-5-5@default"), "{all:?}");
        assert!(all.contains(&"gemini-3.8-flash"));
        assert!(
            !all.iter()
                .any(|id| id.contains("embedding") || id.contains("image"))
        );
        // Every one is a model rig can be asked for.
        for id in all {
            let reference = ModelRef::parse(&format!("{VERTEX}/{id}")).unwrap();
            let made = connect(&reference, Credential::key("t"), Some("shop/global"));
            assert!(made.is_ok(), "{id}: {made:?}");
        }
    }

    fn vertex_for(maker: Maker, model: &str, address: &str) -> Vertex {
        Vertex::new(
            Account::read(address),
            maker,
            model,
            &Secret::from("ya29.token"),
        )
        .unwrap()
    }

    fn sent(through: &Vertex, uri: &str, body: &Value) -> (Request<Bytes>, Value) {
        let request = Request::post(uri)
            .header("x-api-key", "unused")
            .header("x-goog-api-key", "unused")
            .header("anthropic-version", "2023-06-01")
            .body(Bytes::from(serde_json::to_vec(body).unwrap()))
            .unwrap();
        let sent = through.readdressed(request).unwrap();
        let body = serde_json::from_slice(sent.body()).unwrap();
        (sent, body)
    }

    #[test]
    fn a_gemini_request_goes_to_the_projects_own_address() {
        let through = vertex_for(Maker::Google, "gemini-3.8-flash", "shop/europe-west4");
        let asked = json!({ "contents": [] });
        let (request, body) = sent(
            &through,
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-3.8-flash:streamGenerateContent?alt=sse",
            &asked,
        );
        assert_eq!(
            request.uri().to_string(),
            "https://europe-west4-aiplatform.googleapis.com/v1/projects/shop/locations/europe-west4/publishers/google/models/gemini-3.8-flash:streamGenerateContent?alt=sse"
        );
        assert_eq!(request.headers()["authorization"], "Bearer ya29.token");
        assert!(!request.headers().contains_key("x-goog-api-key"));
        assert!(!format!("{:?}", request.headers()).contains("ya29"));
        assert_eq!(body, asked);
    }

    #[test]
    fn a_claude_request_names_its_version_in_the_body_and_its_model_in_the_address() {
        let through = vertex_for(Maker::Anthropic, "claude-sonnet-5-5", "shop/global");
        let uri = "https://api.anthropic.com/v1/messages";
        let asked = json!({ "model": "claude-sonnet-5-5", "max_tokens": 16, "stream": true });
        let (request, body) = sent(&through, uri, &asked);
        assert_eq!(
            request.uri().to_string(),
            "https://aiplatform.googleapis.com/v1/projects/shop/locations/global/publishers/anthropic/models/claude-sonnet-5-5:streamRawPredict"
        );
        assert!(!request.headers().contains_key("x-api-key"));
        assert!(!request.headers().contains_key("anthropic-version"));
        assert_eq!(
            body,
            json!({ "max_tokens": 16, "stream": true, "anthropic_version": CLAUDE_VERSION })
        );
        let (whole, _) = sent(&through, uri, &json!({ "max_tokens": 16 }));
        assert!(whole.uri().path().ends_with(":rawPredict"));
    }

    /// What rig itself writes for `known`, as it leaves for Vertex: the
    /// address it is posted to and its body.
    fn left(known: &str, maker: Maker, streams: bool) -> (String, Value) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = listener.local_addr().unwrap();
        let serving = std::thread::spawn(move || {
            let mut reader = BufReader::new(listener.accept().unwrap().0);
            let (mut head, mut length) = (String::new(), 0);
            while !head.ends_with("\r\n\r\n") {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                head += &line;
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            reader
                .into_inner()
                .write_all(
                    b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
            (head, serde_json::from_slice(&body).unwrap())
        });
        let mut there = vertex_for(maker, "m", "shop/global");
        there.model = format!("http://{at}/v1/models/m").into();
        let gateway = through(there, &ModelRef::parse(known).unwrap()).unwrap();
        let asked = async {
            if streams {
                let mut conversation = crate::Conversation::new();
                conversation.ask("How are orders doing?");
                let turn = crate::Turn {
                    preamble: "Be brief.",
                    tools: &[],
                    max_tokens: 100,
                    effort: crate::Effort::Usual,
                };
                gateway
                    .step_streaming(&mut conversation, turn, |_| {})
                    .await
                    .is_err()
            } else {
                gateway.check().await.is_err()
            }
        };
        let refused = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(asked);
        assert!(refused);
        let (head, body): (String, Value) = serving.join().unwrap();
        assert!(head.contains("authorization: Bearer ya29.token"), "{head}");
        assert!(!head.contains("unused"), "{head}");
        (head.lines().next().unwrap().to_owned(), body)
    }

    #[test]
    fn what_rig_writes_reaches_vertex_whole() {
        let (claude, gemini) = ("anthropic/claude-sonnet-5-5", "gcp.gemini/gemini-3.8-flash");
        let (to, body) = left(claude, Maker::Anthropic, false);
        assert_eq!(to, "POST /v1/models/m:rawPredict HTTP/1.1");
        assert_eq!(body["anthropic_version"], CLAUDE_VERSION);
        assert!(body.get("model").is_none());
        assert!(body["messages"].is_array());
        let (to, _) = left(claude, Maker::Anthropic, true);
        assert_eq!(to, "POST /v1/models/m:streamRawPredict HTTP/1.1");
        let (to, body) = left(gemini, Maker::Google, false);
        assert_eq!(to, "POST /v1/models/m:generateContent HTTP/1.1");
        assert!(body["contents"].is_array());
        let (to, _) = left(gemini, Maker::Google, true);
        assert_eq!(
            to,
            "POST /v1/models/m:streamGenerateContent?alt=sse HTTP/1.1"
        );
    }

    #[test]
    fn a_continent_has_a_host_of_its_own() {
        let through = vertex_for(Maker::Google, "gemini-3.8-flash", "shop/eu");
        assert!(
            through
                .model
                .starts_with("https://aiplatform.eu.rep.googleapis.com/v1/")
        );
    }

    /// rig says the same of no sign-in as of no network.
    #[test]
    fn a_request_that_never_left_is_not_blamed_on_the_network_alone() {
        let error = Error::from(rig_core::ProviderError::Provider(
            "An unexpected error occurred. Verify Internet connection or AWS keys".into(),
        ));
        let told = error.trouble(BEDROCK);
        assert_eq!((&*told.said, told.cause), (UNSENT, Cause::Key));
        assert!(told.fix.contains("aws sso login"), "{}", told.fix);
    }

    #[test]
    fn a_refusal_says_whether_it_is_the_sign_in_or_the_model() {
        let of = |vendor, status, said: &str| refusal(vendor, status, said).map(|(cause, _)| cause);
        assert_eq!(
            of(
                BEDROCK,
                Some(400),
                "invocation of model id x with on-demand throughput isn’t supported"
            ),
            Some(Cause::Model)
        );
        assert_eq!(
            of(
                BEDROCK,
                Some(403),
                "you don't have access to the model with the specified model id."
            ),
            Some(Cause::Model)
        );
        assert_eq!(
            of(
                BEDROCK,
                Some(403),
                "the security token included in the request is expired"
            ),
            Some(Cause::Key)
        );
        assert_eq!(
            of(BEDROCK, None, "no credentials in the property bag"),
            Some(Cause::Key)
        );
        assert_eq!(of(BEDROCK, Some(500), "internal"), None);
        assert_eq!(of(VERTEX, Some(429), "quota exceeded"), Some(Cause::Busy));
        assert_eq!(of("openai", Some(403), "expired"), None);
    }
}
