//! The app's side of the AI gateway: where a provider's key is read from,
//! and the check that runs before anything is saved. All of it runs on the
//! IO thread; a key is read from the Keychain there, handed to rig, and
//! never kept in a view.

use std::future::Future;
use std::sync::Arc;

use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

use gpui::{App, SharedString};
use sequelizer_ai::{ANSWERS, Group, Lists, LocalModel, lists};
use sequelizer_ai::{
    Cause, Checked, Conversation, Credential, Effort, Gateway, ModelRef, Route, Spend, Stepped,
    Tool, Trouble, Turn,
};
use sequelizer_store::{AiProvider, Check, KeyFrom, Store, Tier};
use std::time::SystemTime;

use crate::io::Io;
use crate::local::Local;
use crate::secrets::Secrets;

/// The longest a check may take before it counts as failed: long enough
/// for a cold local model to load, short enough not to look stuck.
const CHECK_TIMEOUT: Duration = Duration::from_secs(45);
/// The same on this Mac, where the model may first be read from the disk
/// into memory: many gigabytes of it.
const LOCAL_CHECK_TIMEOUT: Duration = Duration::from_secs(180);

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

/// The provider is set up, but its key isn't here.
pub fn no_key(vendor: &str) -> Trouble {
    let name = sequelizer_ai::display_name(vendor);
    trouble(
        format!("Sequelizer doesn't have your {name} key"),
        "Paste it in Settings › General.",
    )
    .because(Cause::Key)
}

/// Who answers, as the store and the secrets have it now.
#[derive(Debug)]
pub enum Answers {
    /// Nobody was chosen.
    Nobody,
    /// This provider was, but its key isn't here.
    NoKey(&'static str),
    /// This model (`vendor/model`), from this provider.
    By(Box<str>, AiProvider),
}

/// Who answers. Everything that asks a model starts from this, so nothing
/// begins that a missing key would end halfway.
pub fn who_answers(store: &Store) -> Result<Answers, sequelizer_store::Error> {
    answers_of(store, |vendor| Secrets::AI.lacks(vendor))
}

fn answers_of(
    store: &Store,
    lacks: impl Fn(&str) -> bool,
) -> Result<Answers, sequelizer_store::Error> {
    let Some(model) = store.ai_job_model(ANSWERS)? else {
        return Ok(Answers::Nobody);
    };
    let Some(vendor) = vendor_of(&model) else {
        return Ok(Answers::Nobody);
    };
    let provider = store
        .ai_providers()?
        .into_iter()
        .find(|p| *p.vendor == *vendor);
    Ok(match provider {
        None => Answers::Nobody,
        Some(p) if p.key_from == KeyFrom::Keychain && lacks(vendor) => Answers::NoKey(vendor),
        Some(provider) => Answers::By(model, provider),
    })
}

/// A cheaper model beside the one that answers, in Converse: which of the
/// two a question goes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tiered {
    pub tier: Tier,
    /// The cheaper, `vendor/model`.
    pub first: Box<str>,
    pub names: Names,
}

/// What the two are called side by side: Haiku, and Sonnet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Names {
    pub first: SharedString,
    pub then: SharedString,
}

impl Names {
    /// Of two models, each `vendor/model`.
    pub fn of(first: &str, then: &str) -> Self {
        let (first, then) = sequelizer_ai::short_names(&called(first), &called(then));
        Self {
            first: SharedString::from(String::from(first)),
            then: SharedString::from(String::from(then)),
        }
    }
}

/// `vendor/model` as people say it, or the model's own id where no list
/// has a name for it.
pub fn called(reference: &str) -> SharedString {
    crate::settings::catalog_model(reference).map_or_else(
        || {
            let id = reference.split_once('/').map_or(reference, |(_, id)| id);
            SharedString::from(id.to_owned())
        },
        |model| SharedString::from(model.display_name()),
    )
}

/// The model that can answer before `model` does: the one `picked`, where
/// it still costs less and is the same provider's, else the newest that
/// does. `None` where none is cheap enough.
pub fn first_for(picked: Option<&str>, model: &str) -> Option<Box<str>> {
    let (vendor, id) = model.split_once('/')?;
    let fits = |picked: &&str| {
        picked
            .split_once('/')
            .filter(|(theirs, _)| *theirs == vendor)
            .and_then(|(_, first)| sequelizer_ai::times_less(vendor, first, id))
            .is_some_and(|times| times > 1.)
    };
    picked.filter(fits).map(Box::from).or_else(|| {
        let newest = sequelizer_ai::cheaper(vendor, id).into_iter().next()?;
        Some(format!("{vendor}/{}", newest.id()).into())
    })
}

/// The cheaper model beside `model`, where the person turned that on.
pub fn tiered(store: &Store, model: &str) -> Option<Tiered> {
    // Unreadable is as if off: the model they chose answers.
    let tier = store.ai_tier(ANSWERS).ok().flatten()?;
    let picked = store.ai_first_model(ANSWERS).ok().flatten();
    let first = first_for(picked.as_deref(), model)?;
    Some(Tiered {
        tier,
        names: Names::of(&first, model),
        first,
    })
}

/// Chooses `model` to answer. Where the cheaper one always did, it no
/// longer does: the one just picked is the one they mean.
pub fn choose(store: &Store, model: &str) -> Result<(), sequelizer_store::Error> {
    store.set_ai_job_model(ANSWERS, model)?;
    if store.ai_tier(ANSWERS)? == Some(Tier::Cheaper) {
        store.set_ai_tier(ANSWERS, Some(Tier::Stronger))?;
    }
    Ok(())
}

/// Those of `providers` whose key isn't here.
pub fn without_keys(providers: &[AiProvider]) -> Vec<Box<str>> {
    providers
        .iter()
        .filter(|p| p.key_from == KeyFrom::Keychain && Secrets::AI.lacks(&p.vendor))
        // The settings' own copies of the few there are.
        .map(|p| p.vendor.clone())
        .collect()
}

/// Reads the key on the IO thread's blocking pool.
async fn credential(vendor: &'static str, key: Key) -> Result<Credential, Trouble> {
    if vendor == sequelizer_ai::VERTEX {
        let signed = tokio::task::spawn_blocking(crate::db::cloud::google_access).await;
        return match signed {
            Ok(Ok(token)) => Ok(Credential::key(String::from(token))),
            Ok(Err(error)) => {
                Err(trouble("Not signed in to Google Cloud", error.to_string()).because(Cause::Key))
            }
            Err(_) => Err(trouble("Signing in was stopped", "")),
        };
    }
    match key {
        Key::Typed(key) => Ok(Credential::key(String::from(key))),
        Key::Environment => Ok(Credential::Environment),
        Key::None => Ok(Credential::None),
        Key::Keychain => {
            let read = tokio::task::spawn_blocking(move || Secrets::AI.get(vendor));
            match read.await {
                Ok(Ok(Some(key))) => Ok(Credential::key(String::from(key))),
                Ok(Ok(None)) => Err(no_key(vendor)),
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

/// `told`, or, where an AWS profile was typed and it is the profile that
/// can't sign in, exactly why: Bedrock's client doesn't say.
async fn why_unsigned(vendor: &str, address: Option<&str>, told: Trouble) -> Trouble {
    let account = sequelizer_ai::Account::read(address.unwrap_or_default());
    if vendor != sequelizer_ai::BEDROCK || told.cause != Cause::Key || account.who.is_empty() {
        return told;
    }
    match crate::db::storage::unsigned(account.who, account.place).await {
        None => told,
        Some(why) => trouble("Not signed in to AWS", why).because(Cause::Key),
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
        let allowed = allowed(vendor, CHECK_TIMEOUT, LOCAL_CHECK_TIMEOUT);
        match tokio::time::timeout(allowed, gateway.check()).await {
            Ok(Ok(checked)) => Ok(checked),
            Ok(Err(error)) => {
                Err(why_unsigned(vendor, address.as_deref(), error.trouble(vendor)).await)
            }
            Err(_) => Err(trouble(
                format!("No answer in {} s", allowed.as_secs()),
                format!(
                    "{} didn't answer in time. Try again; for one on the network, check that this Mac reaches it.",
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

/// What arrives while a reply streams, on its way to the window.
#[derive(Debug)]
pub enum Heard {
    /// The model's thinking.
    Thought(Box<str>),
    /// The reply's words.
    Said(Box<str>),
}

/// The longest one step of an answer may take: a slow model writing a long
/// reply, not a stuck one.
const STEP_TIMEOUT: Duration = Duration::from_secs(120);
/// The same on this Mac, which reads and thinks far slower than a
/// provider's machines.
const LOCAL_STEP_TIMEOUT: Duration = Duration::from_secs(600);

/// `usual`, or `local` where `vendor` runs on this Mac.
fn allowed(vendor: &str, usual: Duration, local: Duration) -> Duration {
    if sequelizer_ai::group(vendor) == Group::OnThisMac {
        local
    } else {
        usual
    }
}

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
            trouble(
                "Unknown provider",
                "Pick another model in Settings › General.",
            )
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

/// What a step is sent with, over its conversation.
#[derive(Debug, Clone)]
pub struct Told {
    pub rules: Arc<str>,
    pub tools: Arc<[Tool]>,
    pub effort: Effort,
}

impl Told {
    pub fn new(rules: impl Into<Arc<str>>, tools: Arc<[Tool]>) -> Self {
        Self {
            rules: rules.into(),
            tools,
            effort: Effort::Usual,
        }
    }

    pub fn with_effort(self, effort: Effort) -> Self {
        Self { effort, ..self }
    }
}

/// Sends `conversation` once and hands it back with what the model said,
/// unless the month's limit is reached. What it cost is recorded even where
/// nobody waits for the answer any more: a step stopped halfway is paid for
/// all the same. The conversation travels to the IO thread and back: no copy of it is
/// kept while the step runs. With `heard`, the reply streams: the
/// model's thinking and its words are sent there as they arrive.
pub fn step(
    cx: &App,
    gateway: &Arc<Gateway>,
    (vendor, model): (&'static str, &str),
    conversation: Conversation,
    told: Told,
    heard: Option<UnboundedSender<Heard>>,
) -> impl Future<Output = (Option<Conversation>, Result<Stepped, Trouble>)> + use<> {
    step_within(
        cx,
        gateway,
        (vendor, model),
        conversation,
        told,
        heard,
        STEP_TOKENS,
    )
}

/// [`step`], writing at most `max_tokens`: a description of a wide table
/// is longer than an answer.
pub fn step_within(
    cx: &App,
    gateway: &Arc<Gateway>,
    (vendor, model): (&'static str, &str),
    conversation: Conversation,
    told: Told,
    heard: Option<UnboundedSender<Heard>>,
    max_tokens: u64,
) -> impl Future<Output = (Option<Conversation>, Result<Stepped, Trouble>)> + use<> {
    let gateway = Arc::clone(gateway);
    let model: Box<str> = model.into(); // recorded once the step has ended
    let limit = cx.global::<Local>().ask(month_limit);
    let (tell, ended) = tokio::sync::oneshot::channel();
    cx.spawn(async move |cx| {
        if let Some(over) = limit.await.flatten().filter(|limit| limit.reached(0.)) {
            // Nobody may be waiting any more.
            tell.send((Some(conversation), Err(over_limit(over)))).ok();
            return;
        }
        if tell.is_closed() {
            return; // stopped before anything was sent
        }
        let sending = cx.update(|cx| {
            let work = send(gateway, vendor, conversation, told, heard, max_tokens);
            cx.global::<Io>().spawn(work)
        });
        let (conversation, stepped) = match sending.await {
            Ok((conversation, stepped)) => (Some(conversation), stepped),
            Err(_) => (None, Err(trouble("The answer was stopped", ""))),
        };
        if let Some(spend) = paid(&stepped) {
            cx.update(|cx| {
                cx.global::<Local>()
                    .ask(move |store| used(store, &model, spend))
            })
            .await;
        }
        tell.send((conversation, stepped)).ok();
    })
    .detach();
    async move {
        ended
            .await
            .unwrap_or_else(|_| (None, Err(trouble("The answer was stopped", ""))))
    }
}

/// What a step is counted as. One that ran out of time, or came back
/// broken, was asked all the same: it counts, at a cost nobody told.
fn paid(stepped: &Result<Stepped, Trouble>) -> Option<Spend> {
    match stepped {
        Ok(stepped) => Some(stepped.spend),
        Err(trouble) => matches!(trouble.cause, Cause::Slow | Cause::Answer).then(Spend::default),
    }
}

/// Unrecorded, the limit would undercount; the answer stands either way.
fn used(store: &Store, model: &str, spend: Spend) -> Option<()> {
    store
        .ai_used(&sequelizer_store::AiUse {
            at: SystemTime::now(),
            job: ANSWERS,
            model,
            tokens_in: spend.input_tokens,
            tokens_cached: spend.cached_tokens,
            tokens_out: spend.output_tokens,
            cost_usd: spend.cost_usd,
        })
        .ok()
}

/// The month's AI limit and what is spent of it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MonthLimit {
    pub limit: f64,
    pub spent: f64,
}

impl MonthLimit {
    /// Spent most of it: Converse says so before it runs out.
    const NEAR: f64 = 0.8;

    /// Whether `more` on top of what is spent reaches the limit.
    pub fn reached(self, more: f64) -> bool {
        self.spent + more >= self.limit
    }

    /// Spent at least most of it but not all.
    pub fn near(self) -> bool {
        !self.reached(0.) && self.spent >= self.limit * Self::NEAR
    }
}

/// The limit set in Settings, if there is one, and the month's spend.
pub fn month_limit(store: &mut Store) -> Option<MonthLimit> {
    let limit = store.ai_limit_usd().ok().flatten()?;
    let (since, ..) = crate::settings::month(SystemTime::now());
    let spent = store
        .ai_spend_since(since)
        .map_or(0., |spend| spend.total_usd());
    Some(MonthLimit { limit, spent })
}

fn over_limit(over: MonthLimit) -> Trouble {
    trouble(
        format!("This month's limit of ${:.2} is reached", over.limit),
        "Raise or remove the limit in Settings › General to ask more this month.",
    )
    .because(Cause::Limit)
}

/// One step, on the IO thread: it ends by itself, waited for or not.
async fn send(
    gateway: Arc<Gateway>,
    vendor: &'static str,
    mut conversation: Conversation,
    told: Told,
    heard: Option<UnboundedSender<Heard>>,
    max_tokens: u64,
) -> (Conversation, Result<Stepped, Trouble>) {
    {
        let turn = Turn {
            preamble: &told.rules,
            tools: &told.tools,
            max_tokens,
            effort: told.effort,
        };
        let stepping = async {
            match &heard {
                Some(heard) => {
                    gateway
                        .step_streaming(&mut conversation, turn, |fragment| {
                            // A panel closed mid-answer reads no more; the
                            // step still ends, to be counted.
                            heard
                                .send(match fragment {
                                    sequelizer_ai::Heard::Thought(words) => {
                                        Heard::Thought(words.into())
                                    }
                                    sequelizer_ai::Heard::Said(words) => Heard::Said(words.into()),
                                })
                                .ok();
                        })
                        .await
                }
                None => gateway.step(&mut conversation, turn).await,
            }
        };
        let allowed = allowed(vendor, STEP_TIMEOUT, LOCAL_STEP_TIMEOUT);
        let stepped = match tokio::time::timeout(allowed, stepping).await {
            Ok(stepped) => stepped.map_err(|error| error.trouble(vendor)),
            Err(_) => Err(trouble(
                format!("No answer in {} s", allowed.as_secs()),
                "The model didn't answer in time. Try again, or pick a faster model in Settings › General.",
            )
            .because(Cause::Slow)),
        };
        (conversation, stepped)
    }
}

/// The models servers were found to have, by vendor.
#[derive(Debug, Default)]
pub struct Served(Vec<(&'static str, Vec<LocalModel>)>);

impl Served {
    pub fn put(&mut self, vendor: &'static str, models: Vec<LocalModel>) {
        self.0.retain(|(known, _)| *known != vendor);
        self.0.push((vendor, models));
    }

    pub fn of(&self, vendor: &str) -> &[LocalModel] {
        self.0
            .iter()
            .find(|(known, _)| *known == vendor)
            .map_or(&[], |(_, models)| models)
    }

    /// What `provider` can be asked for, where rig's catalog doesn't say:
    /// what its server has, or the one that answered its last check, where
    /// it lists none (Azure never does) or isn't running.
    pub fn offers(&self, provider: &AiProvider) -> Vec<LocalModel> {
        let listed = self.of(&provider.vendor);
        if !listed.is_empty() {
            return listed.to_vec(); // A row each is made of them.
        }
        let checked = provider.checked.as_ref();
        checked
            .and_then(|check| check.model.split_once('/'))
            .map(|(_, id)| LocalModel {
                id: id.into(),
                calls_tools: None,
            })
            .into_iter()
            .collect()
    }
}

/// How long a server may take to say which models it has.
const LIST_TIMEOUT: Duration = Duration::from_secs(10);

/// The models the server of `vendor` has for `key`, by name; asked only
/// from Settings and Converse's list of models.
pub fn served(
    io: &Io,
    vendor: &'static str,
    key: Key,
    address: Option<Box<str>>,
) -> impl Future<Output = Result<Vec<LocalModel>, Trouble>> + use<> {
    let task = io.spawn(async move {
        let credential = credential(vendor, key).await?;
        let listing = sequelizer_ai::served_models(vendor, credential, address.as_deref());
        match tokio::time::timeout(LIST_TIMEOUT, listing).await {
            Ok(Ok(mut models)) => {
                models.sort_by(|a, b| a.id.cmp(&b.id));
                models.dedup_by(|a, b| a.id == b.id);
                Ok(models)
            }
            Ok(Err(error)) => Err(error.trouble(vendor)),
            Err(_) => Err(trouble(
                format!("No answer in {} s", LIST_TIMEOUT.as_secs()),
                "Check the address, and that the server is running.",
            )
            .because(Cause::Slow)),
        }
    });
    async move {
        task.await
            .unwrap_or_else(|_| Err(trouble("The look was stopped", "")))
    }
}

/// The models `vendor`'s server on this Mac has, where it usually answers,
/// or why it didn't.
/// Asked only while the settings window is open.
pub fn local_models(
    io: &Io,
    vendor: &'static str,
) -> impl Future<Output = Result<Vec<LocalModel>, Trouble>> + use<> {
    let task = io.spawn(async move {
        // A server that is running answers at once; one that isn't refuses
        // at once. Two seconds covers a busy one.
        match tokio::time::timeout(
            Duration::from_secs(2),
            sequelizer_ai::served_models(vendor, Credential::None, None),
        )
        .await
        {
            Ok(listed) => listed.map_err(|error| error.trouble(vendor)),
            Err(_) => Err(trouble("No answer in 2 s", "It isn't answering.")),
        }
    });
    async move {
        task.await
            .unwrap_or_else(|_| Err(trouble("The look was stopped", "")))
    }
}

/// Checks `vendor` as `check` does and, only once it passes, hands a
/// typed key to `keep`, run on the IO thread's blocking pool. A key whose
/// check fails is never kept. `keep` is the secrets file in the app.
pub fn check_keeping<K>(
    io: &Io,
    vendor: &'static str,
    model: &str,
    key: Key,
    address: Option<Box<str>>,
    keep: K,
) -> impl Future<Output = Result<Checked, Trouble>> + use<K>
where
    K: FnOnce(&'static str, &str) -> Result<(), Trouble> + Send + 'static,
{
    let typed = match &key {
        // A second copy, kept only until it is kept or the check fails.
        Key::Typed(key) => Some(Box::clone(key)),
        _ => None,
    };
    let checking = check(io, vendor, model, key, address);
    let task = io.spawn(async move {
        let checked = checking.await?;
        if let Some(key) = typed {
            match tokio::task::spawn_blocking(move || keep(vendor, &key)).await {
                Ok(kept) => kept?,
                Err(_) => return Err(trouble("Saving was stopped", "Nothing was saved.")),
            }
        }
        Ok(checked)
    });
    async move {
        task.await
            .unwrap_or_else(|_| Err(trouble("The check was stopped", "")))
    }
}

/// Keeps `key` for `vendor` in Sequelizer's secrets file: `check_keeping`'s
/// `keep` in the app.
pub fn keep_in_secrets(vendor: &'static str, key: &str) -> Result<(), Trouble> {
    Secrets::AI.set(vendor, key).map_err(|error| {
        trouble(
            error.to_string(),
            concat!(
                "The key passed its check but ",
                crate::secrets::store_name!(),
                " refused to keep it. Nothing was saved."
            ),
        )
    })
}

/// Keeps a provider whose check passed: the provider, a model where none is
/// picked yet (the one suggested from the catalog, else the one that
/// answered), and the check's cost, which counts. With `answers`, the
/// person picked that model to answer from now on.
pub fn keep_provider(
    local: &Local,
    vendor: &'static str,
    kept: KeyFrom,
    address: Option<Box<str>>,
    (model, answers): (&str, bool),
    checked: &Checked,
) -> impl Future<Output = Result<(), Trouble>> + use<> {
    let check = Check {
        at: SystemTime::now(),
        // Kept by the store; the check's own copy goes with the job.
        model: model.into(),
        reply: Box::clone(&checked.reply),
        elapsed: checked.elapsed,
        cost_usd: checked.spend.cost_usd,
    };
    let spend = checked.spend;
    let its_own = answers
        || sequelizer_ai::group(vendor) == Group::OnThisMac
        || lists(vendor) != Lists::Catalog;
    let keeping = local.ask(move |store| {
        store.keep_ai_provider(vendor, kept, address.as_deref(), &check)?;
        // The one chosen goes on answering, unless its key is lost.
        if answers || !matches!(who_answers(store)?, Answers::By(..)) {
            let chosen = if its_own {
                Some(check.model.to_string())
            } else {
                sequelizer_ai::suggested_model(vendor).map(|m| format!("{vendor}/{}", m.id()))
            };
            if let Some(chosen) = chosen {
                store.set_ai_job_model(ANSWERS, &chosen)?;
            }
        }
        store.ai_used(&sequelizer_store::AiUse {
            at: check.at,
            job: "check",
            model: &check.model,
            tokens_in: spend.input_tokens,
            tokens_cached: spend.cached_tokens,
            tokens_out: spend.output_tokens,
            cost_usd: spend.cost_usd,
        })
    });
    async move {
        match keeping.await {
            Some(Ok(())) => Ok(()),
            Some(Err(error)) => Err(trouble(
                error.to_string(),
                "The check passed but Sequelizer's own file refused to keep it.",
            )),
            None => Err(trouble("Saving was stopped", "")),
        }
    }
}

/// The model a check asks of `vendor`: the catalog's cheapest for a
/// hosted one; of a server, one it has (one that calls tools if there is
/// one), from `pulled`. None where only the person knows a name.
pub fn check_model_for(vendor: &'static str, pulled: &[LocalModel]) -> Option<String> {
    if vendor == LLAMACPP {
        return Some(format!("{vendor}/{LLAMACPP_MODEL}"));
    }
    match lists(vendor) {
        Lists::Server => pulled
            .iter()
            .find(|m| m.calls_tools != Some(false))
            .or_else(|| pulled.first())
            .map(|m| format!("{vendor}/{}", m.id)),
        // One is picked of those the account has.
        Lists::Typed | Lists::Account => None,
        Lists::Catalog => {
            sequelizer_ai::check_model(vendor).map(|m| format!("{vendor}/{}", m.id()))
        }
    }
}

/// llama.cpp's server, and the name it answers to whatever it loaded.
pub const LLAMACPP: &str = "llamacpp";
pub const LLAMACPP_MODEL: &str = "default";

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

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use sequelizer_store::{Check, Store, Tier};

    use super::{
        ANSWERS, Answers, Cause, Key, KeyFrom, answers_of, check_keeping, check_model_for, choose,
        first_for, tiered,
    };
    use crate::io::Io;

    /// A provider whose key was lost (kept in the Keychain once, or
    /// removed) isn't who answers: a request would only fail.
    #[test]
    fn a_provider_without_its_key_does_not_answer() {
        let store = Store::open_in_memory().unwrap();
        let of = |lost: bool| answers_of(&store, |_| lost).unwrap();
        assert!(matches!(of(false), Answers::Nobody));
        let check = Check {
            at: std::time::SystemTime::now(),
            model: "none".into(),
            reply: "ok".into(),
            elapsed: std::time::Duration::from_millis(1),
            cost_usd: None,
        };
        store
            .keep_ai_provider("anthropic", KeyFrom::Keychain, None, &check)
            .unwrap();
        let model = check_model_for("anthropic", &[]).unwrap();
        store.set_ai_job_model("answers", &model).unwrap();
        assert!(matches!(of(false), Answers::By(by, _) if *by == *model));
        assert!(matches!(of(true), Answers::NoKey("anthropic")));
        // One that needs none is never asked for one.
        store
            .keep_ai_provider("ollama", KeyFrom::None, None, &check)
            .unwrap();
        store.set_ai_job_model("answers", "ollama/none").unwrap();
        assert!(matches!(of(true), Answers::By(..)));
    }

    #[test]
    fn a_cheaper_model_goes_first_only_where_there_is_one() {
        let sonnet = "anthropic/claude-sonnet-5-5";
        let haiku = Some("anthropic/claude-haiku-5-5");
        assert_eq!(first_for(None, sonnet).as_deref(), haiku);
        // Picked for a model since left behind, or one that costs more.
        assert_eq!(
            first_for(Some("openai/gpt-5-mini"), sonnet).as_deref(),
            haiku
        );
        assert_eq!(
            first_for(Some("anthropic/claude-opus-5-5"), sonnet).as_deref(),
            haiku
        );
        let older = Some("anthropic/claude-haiku-4-5");
        assert_eq!(first_for(older, sonnet).as_deref(), older);
        assert_eq!(first_for(None, "anthropic/claude-haiku-5-5"), None);
        assert_eq!(first_for(None, "ollama/qwen"), None);
    }

    #[test]
    fn picking_a_model_to_answer_ends_always_the_cheaper() {
        let store = Store::open_in_memory().unwrap();
        let sonnet = "anthropic/claude-sonnet-5-5";
        choose(&store, sonnet).unwrap();
        assert_eq!(tiered(&store, sonnet), None, "off until turned on");
        store.set_ai_tier(ANSWERS, Some(Tier::First)).unwrap();
        choose(&store, sonnet).unwrap();
        let on = tiered(&store, sonnet).unwrap();
        assert_eq!(on.tier, Tier::First, "stays as it was");
        assert_eq!((&*on.names.first, &*on.names.then), ("Haiku", "Sonnet"));
        store.set_ai_tier(ANSWERS, Some(Tier::Cheaper)).unwrap();
        choose(&store, sonnet).unwrap();
        assert_eq!(tiered(&store, sonnet).unwrap().tier, Tier::Stronger);
    }

    /// A typed key is kept only once its check passes: a check that
    /// fails (here, nothing listens at the address) never reaches `keep`.
    #[test]
    fn a_key_whose_check_fails_is_not_kept() {
        let io = Io::start().unwrap();
        let (kept, heard) = mpsc::channel();
        let model = check_model_for("openai", &[]).unwrap();
        let checking = check_keeping(
            &io,
            "openai",
            &model,
            Key::Typed("sk-test-not-a-key".into()),
            Some("http://127.0.0.1:1".into()),
            move |vendor, key| {
                kept.send((vendor, key.to_owned())).ok();
                Ok(())
            },
        );
        let checked = block_on(checking);
        // Refused at the address: the check got as far as sending.
        let trouble = checked.unwrap_err();
        assert_eq!(trouble.cause, Cause::Unreachable, "{trouble:?}");
        assert!(heard.try_recv().is_err(), "the key was kept");
    }

    fn block_on<T>(future: impl Future<Output = T>) -> T {
        let mut future = std::pin::pin!(future);
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        loop {
            if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut context) {
                return value;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}
