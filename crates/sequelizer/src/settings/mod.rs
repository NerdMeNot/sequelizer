//! Settings › AI, from the design's `AiSetup` boards: which model does each
//! job, which providers are set up and how their keys are kept, and what
//! the AI cost this month. A provider is added only after one tiny request
//! to it passes; its key goes to the Keychain, never to Sequelizer's file.
//!
//! Nothing here touches the network until the window is open: Ollama is
//! looked for when it opens, and a provider is asked only when the person
//! presses Check.

mod access;
mod environments;
mod login;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{
    AnyElement, App, Context, Div, Entity, FocusHandle, Focusable, IntoElement, ParentElement,
    Render, SharedString, Styled, Subscription, Task, Window, div, prelude::*, px, rgb,
};
use sequelizer_ai::{Checked, Group, Job, LocalModel, ModelInfo, ProviderInfo, Trouble};
use sequelizer_store::{AiProvider, AiSpend, Check, KeyFrom};

use crate::ai::{self, Key};
use crate::field::{FieldEvent, TextField};
use crate::io::Io;
use crate::local::Local;
use crate::theme::size::{RADIUS, RADIUS_LARGE, S1, S2, S3, S4, S6};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind, badge, dot};
use crate::units;

/// The content's widest: wider, the tables' rows grow too long to read.
const CONTENT_MAX: f32 = 960.;
/// The section list's width.
const SIDE: f32 = 200.;

/// What the AI section shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    /// Jobs, providers and spend; with no provider, the ways in.
    Overview,
    /// Every provider, and the form for the one picked.
    Add(Option<&'static str>),
    /// One provider: its key, its last check, its models.
    Provider(&'static str),
    /// The model for one job.
    Pick(Job),
    /// What the AI may run, per saved connection.
    Access,
    /// What the assistant may send, per saved connection.
    Privacy,
    /// The AI's own login on one saved connection.
    Login(i64),
    /// The person's environments: names, order, kinds and colours.
    Environments,
}

/// What the store holds for the section, read when the window opens and
/// after every change.
struct Saved {
    providers: Vec<AiProvider>,
    jobs: [Option<Box<str>>; 3],
    limit: Option<f64>,
    spend: AiSpend,
    connections: Vec<access::Conn>,
    /// In pipeline order.
    environments: Vec<sequelizer_store::Environment>,
    /// Saved connections in each environment, by its id.
    environment_use: Vec<(i64, u32)>,
}

/// A local Ollama server: looked for when the window opens.
enum Ollama {
    Looking { _task: Task<()> },
    Running(Vec<LocalModel>),
    Absent,
}

/// The check in flight, or the last one's failure.
enum Checking {
    Idle,
    Running { _task: Task<()> },
    Failed(Trouble),
}

pub struct Settings {
    appearance: Appearance,
    focus: FocusHandle,
    page: Page,
    saved: Option<Saved>,
    ollama: Ollama,
    key: Entity<TextField>,
    address: Entity<TextField>,
    filter: Entity<TextField>,
    limit: Entity<TextField>,
    editing_limit: bool,
    /// Why the typed limit wasn't kept.
    limit_error: Option<&'static str>,
    /// On a provider's page: the key field is open to replace the key.
    replacing: bool,
    checking: Checking,
    show_older: bool,
    /// A step up on production, waiting for the database's name.
    raise: Option<access::Raise>,
    /// Where that name is typed.
    confirm: Entity<TextField>,
    /// The AI login page, while it is open: it holds a connection.
    login: Option<login::LoginPage>,
    environments: environments::EnvironmentsPage,
    _events: Vec<Subscription>,
}

impl Focusable for Settings {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Settings")
            .field("page", &self.page)
            .finish_non_exhaustive()
    }
}

/// rig's own `&'static` name for a vendor stored as text, if this build
/// still knows it.
fn known(vendor: &str) -> Option<ProviderInfo> {
    sequelizer_ai::providers().find(|provider| provider.vendor() == vendor)
}

/// The first moment of this month and of the next, in UTC, and the next
/// one's name: spend is counted from the first and resets on the second.
pub(crate) fn month(now: SystemTime) -> (SystemTime, &'static str, &'static str) {
    let days = now
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() / 86_400);
    let (_, month, day) = units::civil(i64::try_from(days).unwrap_or(0));
    let first = days.saturating_sub(u64::try_from(day - 1).unwrap_or(0));
    let this = units::month_name(month);
    let next = units::month_name(month % 12 + 1);
    (UNIX_EPOCH + Duration::from_secs(first * 86_400), this, next)
}

/// Dollars as the screen writes them: cents for anything a person would
/// notice, more places for the tiny costs of a check.
/// The most a monthly limit may be: a typing slip beyond it is more
/// likely than a budget.
const MOST_LIMIT: f64 = 100_000.;

/// A typed monthly limit: dollars (`20`, `$20`, `1,500.50`), or nothing
/// for no limit. `Err` says what is wrong with it.
fn parse_limit(typed: &str) -> Result<Option<f64>, &'static str> {
    let bare: String = typed
        .trim()
        .trim_start_matches('$')
        .chars()
        .filter(|c| *c != ',')
        .collect();
    if bare.trim().is_empty() {
        return Ok(None);
    }
    let limit = bare
        .trim()
        .parse::<f64>()
        .map_err(|_| "Type an amount in dollars, like 20, or leave it empty for no limit.")?;
    if !limit.is_finite() || limit < 0. {
        return Err("A limit is an amount of dollars, 0 or more. 0 pauses AI.");
    }
    if limit > MOST_LIMIT {
        return Err("Up to $100,000 a month. Leave it empty for no limit.");
    }
    Ok(Some(limit))
}

fn usd(amount: f64) -> String {
    if amount == 0.0 {
        "$0".into()
    } else if amount >= 0.01 {
        format!("${amount:.2}")
    } else {
        // Fractions of a cent read as noise, not as a price.
        "under $0.01".into()
    }
}

/// Price per million tokens in and out: "$2 / $10".
fn price(model: ModelInfo<'_>) -> String {
    let round = |p: f64| {
        let text = format!("{p:.2}");
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    };
    model.price_per_million().map_or_else(
        || "—".into(),
        |(input, output)| format!("${} / ${}", round(input), round(output)),
    )
}

/// A context size: "1 M", "400 k", "1.05 M".
fn tokens(count: Option<u32>) -> String {
    match count {
        None => "—".into(),
        Some(count) if count >= 1_000_000 => {
            let millions = format!("{:.2}", f64::from(count) / 1e6);
            format!("{} M", millions.trim_end_matches('0').trim_end_matches('.'))
        }
        Some(count) if count >= 1_000 => format!("{} k", count / 1_000),
        Some(count) => count.to_string(),
    }
}

/// How long ago `at` was, as people say it.
fn ago(at: SystemTime) -> String {
    let secs = |t: SystemTime| t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    units::ago(secs(SystemTime::now()), secs(at))
}

/// A model reference's catalog row, if the catalog lists it.
/// A model on this Mac is never the catalog's (rig lists Ollama's cloud
/// models under the same names, with cloud prices).
fn catalog_model(reference: &str) -> Option<ModelInfo<'static>> {
    let (vendor, id) = reference.split_once('/')?;
    if sequelizer_ai::group(vendor) == Group::OnThisMac {
        return None;
    }
    sequelizer_ai::models(vendor).find(|model| model.id() == id)
}

/// What a month of `job`'s use would cost on `model`, from this month's
/// requests and their average tokens. `None` before the job was used.
fn month_on(spend: &AiSpend, job: Job, model: ModelInfo<'_>) -> Option<f64> {
    let used = spend.job(job.key()).filter(|used| used.requests > 0)?;
    let (input, output) = model.price_per_million()?;
    // Token totals are counts well under 2^52: exact as f64.
    #[expect(
        clippy::cast_precision_loss,
        reason = "token counts are far below f64's exact integer range"
    )]
    let (tokens_in, tokens_out) = (used.tokens_in as f64, used.tokens_out as f64);
    Some((tokens_in * input + tokens_out * output) / 1e6)
}

impl Settings {
    pub fn new(
        appearance: Appearance,
        page: Page,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = |text: &str, placeholder: &'static str, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut field = TextField::new(text, cx).with_placeholder(placeholder);
                field.set_appearance(appearance, cx);
                field
            })
        };
        let key = cx.new(|cx| {
            let mut field = TextField::new("", cx)
                .secret()
                .mono()
                .with_placeholder("Paste a key");
            field.set_appearance(appearance, cx);
            field
        });
        let address = field("", "The usual address", cx);
        let filter = field("", "Filter", cx);
        let limit = field("", "Dollars a month", cx);
        let confirm = field("", "Database name", cx);
        let rename = field("", "Name", cx);
        let add = field("", "uat, qa, preprod…", cx);
        let events = vec![
            cx.subscribe(&filter, |_, _, _: &FieldEvent, cx| cx.notify()),
            cx.subscribe(&key, |_, _, _: &FieldEvent, cx| cx.notify()),
            cx.subscribe_in(&limit, window, |settings, _, event: &FieldEvent, _, cx| {
                if matches!(event, FieldEvent::Submit) {
                    settings.save_limit(cx);
                }
            }),
            cx.subscribe(&confirm, |settings, _, event: &FieldEvent, cx| {
                if matches!(event, FieldEvent::Submit) {
                    settings.allow(cx);
                    settings.allow_lowering(cx);
                }
                cx.notify();
            }),
            cx.subscribe(&rename, |settings, _, event: &FieldEvent, cx| {
                if matches!(event, FieldEvent::Submit) {
                    settings.finish_rename(cx);
                }
            }),
            cx.subscribe(&add, |settings, _, event: &FieldEvent, cx| {
                if matches!(event, FieldEvent::Submit) {
                    settings.add_environment(cx);
                }
                cx.notify();
            }),
        ];
        let ollama = Self::look_for_ollama(cx);
        let settings = Self {
            appearance,
            focus: cx.focus_handle(),
            page,
            saved: None,
            ollama,
            key,
            address,
            filter,
            limit,
            editing_limit: false,
            limit_error: None,
            replacing: false,
            checking: Checking::Idle,
            show_older: false,
            raise: None,
            confirm,
            login: None,
            environments: environments::EnvironmentsPage::new(rename, add),
            _events: events,
        };
        Self::reload(cx);
        settings
    }

    /// Light or dark, for the page and its fields.
    pub fn set_look(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        let fields = [
            &self.key,
            &self.address,
            &self.filter,
            &self.limit,
            &self.confirm,
            self.environments.rename_field(),
            self.environments.add_field(),
        ];
        for field in fields {
            field.update(cx, |field, cx| field.set_appearance(appearance, cx));
        }
        cx.notify();
    }

    /// Shows `page`, clearing what the last one typed.
    pub fn show(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.page = page;
        self.raise = None;
        self.environments.reset();
        // Leaving the login page closes its connection; opening it connects.
        self.login = None;
        if let Page::Login(id) = page {
            self.open_login(id, cx);
        }
        self.checking = Checking::Idle;
        self.replacing = false;
        self.show_older = false;
        self.key.update(cx, |field, cx| field.set_text("", cx));
        self.filter.update(cx, |field, cx| field.set_text("", cx));
        let address = match page {
            Page::Provider(vendor) => self
                .provider(vendor)
                .and_then(|p| p.address.as_deref())
                .unwrap_or_default(),
            _ => "",
        };
        // The text is copied into the field's own buffer.
        let address = address.to_owned();
        self.address
            .update(cx, |field, cx| field.set_text(&address, cx));
        if let Page::Add(Some(vendor)) = page {
            let wants_key = known(vendor).is_some_and(ProviderInfo::needs_key)
                && ai::key_in_environment(vendor).is_none();
            if wants_key {
                self.key
                    .update(cx, |field, cx| field.focus_handle(cx).focus(window, cx));
            }
        }
        cx.notify();
    }

    /// Types `key` into the key field, as pasting would: for the dev switch
    /// `SEQUELIZER_DEV_AI_KEY`.
    pub fn type_key(&self, key: &str, cx: &mut Context<Self>) {
        self.key.update(cx, |field, cx| field.set_text(key, cx));
    }

    /// Asks for a step up on a saved connection, as its control would:
    /// for `SEQUELIZER_DEV_AI_RAISE=<id>:read|draft-writes|rows`.
    pub fn dev_raise(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, what)) = text.split_once(':') else {
            return;
        };
        let (Ok(id), Some(conn)) = (
            id.parse::<i64>(),
            id.parse().ok().and_then(|id| self.conn(id)),
        ) else {
            return;
        };
        let change = match what {
            "rows" => access::Change::Privacy(sequelizer_engine::AiPrivacy {
                sample_rows: sequelizer_engine::SAMPLE_ROWS,
                ..conn.ai.privacy
            }),
            level => match sequelizer_engine::AiAccess::from_key(level) {
                Some(level) => access::Change::Access(level),
                None => return,
            },
        };
        self.show(
            if matches!(change, access::Change::Privacy(_)) {
                Page::Privacy
            } else {
                Page::Access
            },
            window,
            cx,
        );
        self.ask_change(id, change, window, cx);
        // SEQUELIZER_DEV_AI_CONFIRM: types that name and presses Allow.
        if let Ok(typed) = std::env::var("SEQUELIZER_DEV_AI_CONFIRM") {
            self.confirm
                .update(cx, |field, cx| field.set_text(&typed, cx));
            self.allow(cx);
        }
    }

    /// Presses the add form's Check and add: for `SEQUELIZER_DEV_AI_PRESS`.
    pub fn press_check(&mut self, cx: &mut Context<Self>) {
        if let Page::Add(Some(vendor)) | Page::Provider(vendor) = self.page {
            self.check(vendor, cx);
        }
    }

    fn reload(cx: &Context<Self>) {
        let (since, ..) = month(SystemTime::now());
        let reading = cx.global::<Local>().ask(move |store| {
            let jobs = Job::ALL.map(|job| store.ai_job_model(job.key()).ok().flatten());
            Ok::<_, sequelizer_store::Error>(Saved {
                providers: store.ai_providers()?,
                jobs,
                limit: store.ai_limit_usd()?,
                spend: store.ai_spend_since(since)?,
                connections: store
                    .connections()?
                    .into_iter()
                    .map(|saved| {
                        let ai = store.connection_ai(saved.id, saved.environment.protection)?;
                        Ok(access::Conn { saved, ai })
                    })
                    .collect::<Result<_, sequelizer_store::Error>>()?,
                environments: store.environments()?,
                environment_use: store.environment_use()?,
            })
        });
        cx.spawn(async move |settings, cx| {
            let saved = match reading.await {
                Some(Ok(saved)) => saved,
                // Unreadable: shown as nothing set up; the store said why.
                _ => Saved {
                    providers: Vec::new(),
                    jobs: [None, None, None],
                    limit: None,
                    spend: AiSpend::default(),
                    connections: Vec::new(),
                    environments: Vec::new(),
                    environment_use: Vec::new(),
                },
            };
            settings
                .update(cx, |settings, cx| {
                    settings.saved = Some(saved);
                    // Opened straight on a login page: it connects once the
                    // connection it is for is known.
                    if let Page::Login(id) = settings.page
                        && settings.login.is_none()
                    {
                        settings.open_login(id, cx);
                    }
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    /// A saved connection and its AI settings, by id.
    fn conn(&self, id: i64) -> Option<&access::Conn> {
        self.saved
            .as_ref()?
            .connections
            .iter()
            .find(|conn| conn.saved.id == id)
    }

    fn look_for_ollama(cx: &Context<Self>) -> Ollama {
        let looking = ai::local_models(cx.global::<Io>(), None);
        let task = cx.spawn(async move |settings, cx| {
            let found = looking.await;
            settings
                .update(cx, |settings, cx| {
                    settings.ollama = match found {
                        Ok(models) => Ollama::Running(models),
                        Err(_) => Ollama::Absent,
                    };
                    cx.notify();
                })
                // The window closed meanwhile.
                .ok();
        });
        Ollama::Looking { _task: task }
    }

    fn provider(&self, vendor: &str) -> Option<&AiProvider> {
        self.saved
            .as_ref()?
            .providers
            .iter()
            .find(|p| &*p.vendor == vendor)
    }

    /// The model a check asks: the catalog's cheapest for a hosted vendor,
    /// the first one pulled for Ollama.
    fn check_model(&self, vendor: &'static str) -> Option<String> {
        if vendor == LLAMACPP {
            return Some(format!("{vendor}/{LLAMACPP_MODEL}"));
        }
        if sequelizer_ai::group(vendor) == Group::OnThisMac {
            // A model that calls tools if there is one: it then suits every job.
            let models = self.pulled(vendor);
            return models
                .iter()
                .find(|m| m.calls_tools != Some(false))
                .or_else(|| models.first())
                .map(|m| format!("{vendor}/{}", m.id));
        }
        sequelizer_ai::check_model(vendor).map(|m| format!("{vendor}/{}", m.id()))
    }

    /// Checks `vendor` with the key typed (or where its key is kept) and,
    /// if it passes, keeps the provider, its key, and models for any job
    /// without one.
    fn check(&mut self, vendor: &'static str, cx: &mut Context<Self>) {
        let Some(model) = self.check_model(vendor) else {
            self.checking = Checking::Failed(Trouble::new(
                "No model to ask",
                if sequelizer_ai::group(vendor) == Group::OnThisMac {
                    "Pull one first, for example: ollama pull qwen3:8b"
                } else {
                    "The catalog lists no current model for this provider."
                },
            ));
            cx.notify();
            return;
        };
        let typed = self.key.read(cx).text().trim();
        let key = if !typed.is_empty() {
            // Owned: it moves to the IO thread and into rig; the field is cleared.
            Key::Typed(typed.into())
        } else if let Some(provider) = self.provider(vendor).filter(|_| !self.replacing) {
            Key::from_kept(provider.key_from)
        } else if ai::key_in_environment(vendor).is_some() {
            Key::Environment
        } else if known(vendor).is_some_and(ProviderInfo::needs_key) {
            self.checking = Checking::Failed(Trouble::new(
                "No key",
                sequelizer_ai::key_page(vendor).map_or_else(
                    || "Paste the provider's API key.".to_owned(),
                    |page| format!("Paste a key from {page}."),
                ),
            ));
            cx.notify();
            return;
        } else {
            Key::None
        };
        let typed_key = match &key {
            // A second copy, kept only until it is in the Keychain.
            Key::Typed(key) => Some(Box::clone(key)),
            _ => None,
        };
        let kept = key.kept();
        let address = Some(self.address.read(cx).text().trim())
            .filter(|a| !a.is_empty())
            .map(Box::from);
        let keep_address = address.clone();
        let io = cx.global::<Io>();
        let checking = ai::check(io, vendor, &model, key, address);
        let keeping = typed_key.map(|key| ai::keep_key(io, vendor, key));
        self.key.update(cx, |field, cx| field.set_text("", cx));
        let task = cx.spawn(async move |settings, cx| {
            let checked = checking.await;
            let kept_key = match (&checked, keeping) {
                (Ok(_), Some(keeping)) => keeping.await,
                _ => Ok(()),
            };
            settings
                .update(cx, |settings, cx| match (checked, kept_key) {
                    (Ok(checked), Ok(())) => {
                        settings.keep(vendor, kept, keep_address, &model, &checked, cx);
                    }
                    (Err(trouble), _) | (Ok(_), Err(trouble)) => {
                        settings.checking = Checking::Failed(trouble);
                        cx.notify();
                    }
                })
                .ok();
        });
        self.checking = Checking::Running { _task: task };
        cx.notify();
    }

    /// Keeps a provider whose check passed, gives every job without a model
    /// the one suggested for it, and shows the provider.
    fn keep(
        &self,
        vendor: &'static str,
        kept: KeyFrom,
        address: Option<Box<str>>,
        model: &str,
        checked: &Checked,
        cx: &Context<Self>,
    ) {
        let check = Check {
            at: SystemTime::now(),
            // Kept by the store; the check's own copy goes with the task.
            model: model.into(),
            reply: Box::clone(&checked.reply),
            elapsed: checked.elapsed,
            cost_usd: checked.spend.cost_usd,
        };
        let used_tokens = (checked.spend.input_tokens, checked.spend.output_tokens);
        let local = sequelizer_ai::group(vendor) == Group::OnThisMac;
        let unset: Vec<(Job, String)> = self.saved.as_ref().map_or_else(Vec::new, |saved| {
            Job::ALL
                .into_iter()
                .zip(&saved.jobs)
                .filter(|(_, chosen)| chosen.is_none())
                .filter_map(|(job, _)| {
                    if local {
                        // On this Mac, the model that just answered.
                        Some((job, model.to_owned()))
                    } else {
                        job.suggested_model(vendor)
                            .map(|m| (job, format!("{vendor}/{}", m.id())))
                    }
                })
                .collect()
        });
        let (cost, at) = (checked.spend.cost_usd, check.at);
        let keeping = cx.global::<Local>().ask(move |store| {
            store.keep_ai_provider(vendor, kept, address.as_deref(), &check)?;
            for (job, model) in &unset {
                store.set_ai_job_model(job.key(), model)?;
            }
            // The check is a request like any other: it counts.
            store.ai_used(&sequelizer_store::AiUse {
                at,
                job: "check",
                model: &check.model,
                tokens_in: used_tokens.0,
                tokens_out: used_tokens.1,
                cost_usd: cost,
            })
        });
        cx.spawn(async move |settings, cx| {
            let kept = keeping.await;
            settings
                .update(cx, |settings, cx| {
                    match kept {
                        Some(Ok(())) => {
                            settings.checking = Checking::Idle;
                            settings.replacing = false;
                            settings.page = Page::Provider(vendor);
                        }
                        Some(Err(error)) => {
                            settings.checking = Checking::Failed(Trouble::new(
                                error.to_string(),
                                "The check passed but Sequelizer's own file refused to keep it.",
                            ));
                        }
                        None => {}
                    }
                    Self::reload(cx);
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    /// Removes a provider, its key, and every job's choice of its models.
    fn remove(vendor: &'static str, window: &Window, cx: &Context<Self>) {
        let forgetting = ai::forget_key(cx.global::<Io>(), vendor);
        let removing = cx
            .global::<Local>()
            .ask(move |store| store.forget_ai_provider(vendor));
        cx.spawn_in(window, async move |settings, cx| {
            let forgot = forgetting.await;
            let removed = removing.await;
            settings
                .update_in(cx, |settings, window, cx| {
                    settings.show(Page::Overview, window, cx);
                    if let Err(trouble) = forgot {
                        settings.checking = Checking::Failed(trouble);
                    } else if let Some(Err(error)) = removed {
                        settings.checking = Checking::Failed(Trouble::new(error.to_string(), ""));
                    }
                    Self::reload(cx);
                })
                .ok();
        })
        .detach();
    }

    fn choose(job: Job, model: String, window: &Window, cx: &Context<Self>) {
        let choosing = cx
            .global::<Local>()
            .ask(move |store| store.set_ai_job_model(job.key(), &model));
        cx.spawn_in(window, async move |settings, cx| {
            choosing.await;
            settings
                .update_in(cx, |settings, window, cx| {
                    settings.show(Page::Overview, window, cx);
                    Self::reload(cx);
                })
                .ok();
        })
        .detach();
    }

    fn save_limit(&mut self, cx: &mut Context<Self>) {
        let limit = match parse_limit(self.limit.read(cx).text()) {
            Ok(limit) => limit,
            Err(why) => {
                self.limit_error = Some(why);
                cx.notify();
                return;
            }
        };
        self.editing_limit = false;
        self.limit_error = None;
        let saving = cx.global::<Local>().ask(move |store| match limit {
            Some(limit) => store.set_ai_limit_usd(limit),
            None => store.clear_ai_limit_usd(),
        });
        cx.spawn(async move |settings, cx| {
            saving.await;
            settings.update(cx, |_, cx| Self::reload(cx)).ok();
        })
        .detach();
        cx.notify();
    }
}

impl Render for Settings {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        let content: AnyElement = match (&self.saved, self.page) {
            (None, _) => div().into_any_element(),
            (Some(saved), Page::Overview) if saved.providers.is_empty() => {
                self.empty(palette, cx).into_any_element()
            }
            (Some(saved), Page::Overview) => self.overview(saved, palette, cx).into_any_element(),
            (Some(_), Page::Add(picked)) => self.add(picked, palette, cx).into_any_element(),
            (Some(saved), Page::Provider(vendor)) => self
                .provider_page(saved, vendor, palette, cx)
                .into_any_element(),
            (Some(saved), Page::Pick(job)) => self.pick(saved, job, palette, cx).into_any_element(),
            (Some(saved), Page::Access) => self.access_page(saved, palette, cx).into_any_element(),
            (Some(saved), Page::Privacy) => {
                self.privacy_page(saved, palette, cx).into_any_element()
            }
            (Some(saved), Page::Login(id)) => {
                self.login_page(saved, id, palette, cx).into_any_element()
            }
            (Some(saved), Page::Environments) => self
                .environments_page(saved, palette, cx)
                .into_any_element(),
        };
        div()
            .ui()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.input))
            .text_color(rgb(palette.work_text))
            .body()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.side(palette, cx))
                    .child(
                        div()
                            .id("settings-content")
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_y_scroll()
                            .px(px(S6 + S2))
                            .pb(px(S6))
                            .child(div().max_w(px(CONTENT_MAX)).child(content)),
                    ),
            )
    }
}

/// A rounded card on the work colour.
fn card(palette: &Palette) -> Div {
    div()
        .p(px(S4))
        .rounded(px(RADIUS_LARGE))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.work))
        .flex()
        .flex_col()
        .gap(px(S3))
}

/// A card's heading: bold, then what it is for.
fn heading(palette: &Palette, title: &'static str, note: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .items_baseline()
        .gap(px(S2))
        .child(div().semibold().child(title))
        .child(
            div()
                .small()
                .text_color(rgb(palette.muted))
                .child(note.into()),
        )
}

/// A sentence in the muted colour.
fn note(palette: &Palette, text: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_col()
        .small()
        .text_color(rgb(palette.muted))
        .child(text.into())
}

/// A table's header row.
fn header(palette: &Palette, columns: &[(&'static str, f32)]) -> Div {
    div()
        .flex()
        .gap(px(S3))
        .pb(px(S1))
        .border_b_1()
        .border_color(rgb(palette.line))
        .caption()
        .text_color(rgb(palette.muted))
        .children(
            columns
                .iter()
                .map(|(name, width)| cell(*width).child(*name)),
        )
}

/// A cell of a table: a fixed share of the row, or the rest when `0`.
fn cell(width: f32) -> Div {
    let cell = div().min_w_0().overflow_hidden().whitespace_nowrap();
    if width > 0. {
        cell.w(px(width)).flex_none()
    } else {
        cell.flex_1()
    }
}

/// A field with its name over it and a note under it.
fn labelled(
    palette: &Palette,
    label: &'static str,
    field: &Entity<TextField>,
    under: impl Into<SharedString>,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .small()
                .medium()
                .text_color(rgb(palette.muted))
                .child(label),
        )
        // An entity handle is a cheap reference.
        .child(field.clone())
        .child(note(palette, under))
}

/// A model as the provider page and the picker list it.
struct ModelRow {
    /// `vendor/id`, as a job stores it.
    reference: String,
    name: String,
    id: String,
    provider: &'static str,
    price: String,
    context: String,
    tools: bool,
    /// What this month would have cost on it, once the job was used.
    month: Option<f64>,
}

/// Whether a model calls tools: yes, or no in `no`.
fn tools_cell(palette: &Palette, tools: bool, no: u32) -> Div {
    cell(50.)
        .text_color(rgb(if tools { palette.ok } else { no }))
        .child(if tools { "yes" } else { "no" })
}

/// A label, a value, and what can be done about it.
fn detail_row(
    palette: &Palette,
    label: &'static str,
    value: impl IntoElement,
    actions: Option<AnyElement>,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(S4))
        .py(px(S2))
        .border_b_1()
        .border_color(rgb(palette.line))
        .child(
            div()
                .w(px(120.))
                .flex_none()
                .small()
                .medium()
                .text_color(rgb(palette.muted))
                .child(label),
        )
        .child(div().flex_1().min_w_0().flex().child(value))
        .children(actions)
}

/// A model in the picker: pressed, it becomes `job`'s; a model that can't
/// call tools, for a job that needs them, is shown but can't be pressed.
fn pick_row(
    i: usize,
    row: ModelRow,
    job: Job,
    current: bool,
    palette: &Palette,
    cx: &Context<Settings>,
) -> impl IntoElement + use<> {
    let pickable = row.tools || !job.needs_tools();
    let reference = row.reference;
    div()
        .id(("model", i))
        .flex()
        .items_center()
        .gap(px(S3))
        .py(px(6.))
        .px(px(S1))
        .rounded(px(RADIUS))
        .small()
        .when(current, |d| d.bg(rgb(palette.selection)))
        .when(pickable, |d| {
            d.cursor_pointer()
                .hover(|s| s.bg(rgb(palette.hover)))
                .on_click(cx.listener(move |_, _, window, cx| {
                    // Owned: it moves to the store's thread.
                    Settings::choose(job, reference.clone(), window, cx);
                }))
        })
        .when(!pickable, |d| d.opacity(0.55))
        .child(cell(0.).medium().child(row.name))
        .child(
            cell(140.)
                .text_color(rgb(palette.muted))
                .child(row.provider),
        )
        .child(cell(110.).tabular().child(row.price))
        .child(cell(60.).tabular().child(row.context))
        .child(tools_cell(palette, row.tools, palette.danger))
        .child(
            cell(90.)
                .tabular()
                .child(row.month.map_or_else(|| "—".into(), usd)),
        )
}

/// llama.cpp's server: it serves the one model it was started with, under
/// any name, so the app names it this.
const LLAMACPP: &str = "llamacpp";
const LLAMACPP_MODEL: &str = "default";

/// What works without AI, and what waits for it.
fn stays_off(palette: &Palette) -> Div {
    card(palette)
        .child(heading(palette, "What stays off until then", ""))
        .children(
            [
                (
                    "Assistant panel",
                    "Says AI is off, with a link here. Every other panel works.",
                ),
                (
                    "⇧⌘I in the editor",
                    "Hidden. Completions come from the catalog and never used AI.",
                ),
                (
                    "Database review",
                    "Explains what it would do, and links here.",
                ),
                (
                    "Table memory",
                    "Your own notes still work; no cards are written.",
                ),
            ]
            .into_iter()
            .map(|(what, how)| {
                div()
                    .flex()
                    .gap(px(S3))
                    .child(div().w(px(160.)).flex_none().medium().child(what))
                    .child(note(palette, how))
            }),
        )
}

/// What a failed check said, and what to do.
fn trouble_box(palette: &Palette, trouble: &Trouble) -> Div {
    div()
        .p(px(S3))
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(palette.danger))
        .flex()
        .flex_col()
        .gap(px(S1))
        .child(
            div()
                .flex()
                .gap(px(S2))
                .child(
                    div()
                        .semibold()
                        .text_color(rgb(palette.danger))
                        .child("✕ Refused"),
                )
                .child(
                    div()
                        .mono()
                        .small()
                        .child(SharedString::from(trouble.said.to_string())),
                ),
        )
        .when(!trouble.fix.is_empty(), |d| {
            d.child(note(palette, trouble.fix.to_string()))
        })
}

impl Settings {
    /// The sections: AI, and what the AI may run and see per connection.
    fn side(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let here = match self.page {
            Page::Overview | Page::Add(_) | Page::Provider(_) | Page::Pick(_) => Page::Overview,
            Page::Access | Page::Login(_) => Page::Access,
            Page::Privacy => Page::Privacy,
            Page::Environments => Page::Environments,
        };
        div()
            .w(px(SIDE))
            .flex_none()
            .h_full()
            .px(px(S3))
            .pt(px(S4))
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(
                [
                    (Page::Overview, "AI"),
                    (Page::Access, "AI access"),
                    (Page::Privacy, "AI privacy"),
                    (Page::Environments, "Environments"),
                ]
                .into_iter()
                .map(|(page, name)| {
                    let on = page == here;
                    div()
                        .id(name)
                        .px(px(S2))
                        .h(px(28.))
                        .flex()
                        .items_center()
                        .rounded(px(RADIUS))
                        .cursor_pointer()
                        .when(on, |d| d.bg(rgb(palette.selection)).semibold())
                        .when(!on, |d| d.hover(|s| s.bg(rgb(palette.hover))))
                        .child(name)
                        .on_click(cx.listener(move |settings, _, window, cx| {
                            settings.show(page, window, cx);
                        }))
                }),
            )
    }

    /// The page's title, what it is for, and how AI stands.
    fn title(
        &self,
        palette: &Palette,
        title: impl Into<SharedString>,
        sub: impl Into<SharedString>,
    ) -> Div {
        let (state, color) = match &self.saved {
            Some(saved) if saved.providers.is_empty() => ("Off".to_owned(), palette.warning),
            Some(saved) => (
                format!(
                    "On · {}",
                    saved
                        .providers
                        .iter()
                        .map(|p| sequelizer_ai::display_name(&p.vendor))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                palette.ok,
            ),
            None => (String::new(), palette.muted),
        };
        div()
            .pt(px(S3))
            .pb(px(S4))
            .flex()
            .items_start()
            .justify_between()
            .gap(px(S4))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(div().headline().child(title.into()))
                    .child(note(palette, sub)),
            )
            .when(!state.is_empty(), |d| d.child(badge(state, color)))
    }

    fn back(
        palette: &Palette,
        label: &'static str,
        to: Page,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        Button::new("settings-back", label)
            .kind(Kind::Quiet)
            .icon(crate::assets::Icon::ChevronLeft)
            .small()
            .render(palette)
            .on_click(cx.listener(move |settings, _, window, cx| settings.show(to, window, cx)))
    }

    /// No provider yet: the ways in, what was found, and what stays off.
    fn empty(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let ways: [(&'static str, &'static str, &'static str, Page); 2] = [
            (
                "Use an API key",
                "Anthropic, OpenAI, Google Gemini, OpenRouter, and more. You pay the provider for what you use.",
                "Choose a provider →",
                Page::Add(None),
            ),
            (
                "Run a model on this Mac",
                "Ollama or a llama.cpp server. Free, and nothing leaves the Mac. Answers are slower and simpler.",
                "Set up Ollama →",
                Page::Add(Some("ollama")),
            ),
        ];
        let found = self.found();
        div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(self.title(palette, "AI", "Not set up."))
            .child(
                card(palette)
                    .child(div().child(
                        "Sequelizer works fully without AI. Turn it on to get answers that explain plans and draft SQL, ⇧⌘I edits in the editor, the database review, and table memory.",
                    ))
                    .child(div().flex().gap(px(S3)).children(ways.into_iter().enumerate().map(
                        |(i, (title, what, go, page))| {
                            div()
                                .id(("way", i))
                                .flex_1()
                                .min_w_0()
                                .p(px(S3))
                                .rounded(px(RADIUS))
                                .border_1()
                                .border_color(rgb(palette.border))
                                .cursor_pointer()
                                .hover(|s| s.bg(rgb(palette.hover)))
                                .flex()
                                .flex_col()
                                .gap(px(S1))
                                .child(div().semibold().child(title))
                                .child(note(palette, what))
                                .child(div().small().text_color(rgb(palette.accent)).child(go))
                                .on_click(cx.listener(move |settings, _, window, cx| {
                                    settings.show(page, window, cx);
                                }))
                        },
                    ))),
            )
            .child(
                card(palette)
                    .child(heading(
                        palette,
                        "Found on this Mac",
                        "looked for when this window opened; nothing sent anywhere",
                    ))
                    .when(found.is_empty(), |d| {
                        d.child(note(
                            palette,
                            match self.ollama {
                                Ollama::Looking { .. } => "Looking…",
                                _ => "No running Ollama, and no provider key in this app's environment.",
                            },
                        ))
                    })
                    .children(found.into_iter().enumerate().map(|(i, (vendor, how))| {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(S3))
                            .child(dot(palette.ok, 8.))
                            .child(div().semibold().child(sequelizer_ai::display_name(vendor)))
                            .child(note(palette, how).flex_1())
                            .child(
                                Button::new(("found", i), "Use it")
                                    .small()
                                    .render(palette)
                                    .on_click(cx.listener(move |settings, _, window, cx| {
                                        settings.show(Page::Add(Some(vendor)), window, cx);
                                    })),
                            )
                    })),
            )
            .child(stays_off(palette))
    }

    /// Providers found on this Mac but not set up: a running Ollama, and
    /// keys in this app's environment.
    fn found(&self) -> Vec<(&'static str, String)> {
        let set_up = |vendor: &str| self.provider(vendor).is_some();
        let ollama = match &self.ollama {
            Ollama::Running(models) if !set_up("ollama") => Some((
                "ollama",
                format!(
                    "Running at localhost:11434 with {} model{}",
                    models.len(),
                    if models.len() == 1 { "" } else { "s" }
                ),
            )),
            _ => None,
        };
        ollama
            .into_iter()
            .chain(
                sequelizer_ai::providers()
                    .map(ProviderInfo::vendor)
                    .filter(|vendor| !set_up(vendor))
                    .filter_map(|vendor| {
                        ai::key_in_environment(vendor).map(|name| {
                            (vendor, format!("{name} is set in this app's environment"))
                        })
                    }),
            )
            .collect()
    }

    /// Jobs and their models, providers, and the month's spend.
    fn overview(&self, saved: &Saved, palette: &Palette, cx: &Context<Self>) -> Div {
        let jobs = Job::ALL
            .into_iter()
            .zip(&saved.jobs)
            .map(|(job, chosen)| Self::job_row(saved, job, chosen.as_deref(), palette, cx));
        let providers = saved
            .providers
            .iter()
            .filter_map(|provider| Self::provider_row(saved, provider, palette, cx));
        let found = self
            .found()
            .into_iter()
            .enumerate()
            .map(|(i, (vendor, how))| Self::found_row(i, vendor, how, palette, cx));
        div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(self.title(
                palette,
                "AI",
                "Which models do which job, who provides them, and what it costs.",
            ))
            .when_some(self.failure(), |d, trouble| d.child(trouble_box(palette, trouble)))
            .child(
                card(palette)
                    .child(heading(
                        palette,
                        "Models for each job",
                        "a fast model where speed matters, a careful one where it pays",
                    ))
                    .child(header(
                        palette,
                        &[
                            ("Job", 0.),
                            ("Model", 220.),
                            ("Price in / out", 110.),
                            ("Context", 60.),
                            ("This month", 130.),
                        ],
                    ))
                    .children(jobs),
            )
            .child(
                card(palette)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(heading(
                                palette,
                                "Providers",
                                "requests go straight from this Mac to the provider; no Sequelizer server in between",
                            ))
                            .child(
                                Button::new("add-provider", "Add provider")
                                    .small()
                                    .render(palette)
                                    .on_click(cx.listener(|settings, _, window, cx| {
                                        settings.show(Page::Add(None), window, cx);
                                    })),
                            ),
                    )
                    .children(providers)
                    .children(found),
            )
            .child(self.limit_card(saved, palette, cx))
            .child(note(
                palette,
                "Prices and context sizes come from rig's model catalog, the same table the app prices each answer with. Costs are list-price estimates from each reply's token counts; your provider's invoice is the final word.",
            ))
    }

    /// The last check's failure, if it failed.
    const fn failure(&self) -> Option<&Trouble> {
        match &self.checking {
            Checking::Failed(trouble) => Some(trouble),
            _ => None,
        }
    }

    /// A job, its model (pressed, the picker), its price and this month's use.
    fn job_row(
        saved: &Saved,
        job: Job,
        chosen: Option<&str>,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let model = chosen.and_then(catalog_model);
        let used = saved.spend.job(job.key());
        let label = match (model, chosen) {
            (Some(model), _) => model.display_name().to_owned(),
            (None, Some(chosen)) => chosen.to_owned(),
            (None, None) => "Pick a model".into(),
        };
        div()
            .flex()
            .items_center()
            .gap(px(S3))
            .py(px(S2))
            .border_b_1()
            .border_color(rgb(palette.line))
            .child(
                cell(0.)
                    .flex()
                    .flex_col()
                    .child(div().semibold().child(job.title()))
                    .child(note(palette, job.used_in())),
            )
            .child(
                cell(220.).child(
                    Button::new(("pick", job_index(job)), label)
                        .menu()
                        .small()
                        .render(palette)
                        .on_click(cx.listener(move |settings, _, window, cx| {
                            settings.show(Page::Pick(job), window, cx);
                        })),
                ),
            )
            .child(
                cell(110.)
                    .small()
                    .tabular()
                    .child(model.map_or_else(|| "—".into(), price)),
            )
            .child(
                cell(60.)
                    .small()
                    .tabular()
                    .child(tokens(model.and_then(ModelInfo::context_window))),
            )
            .child(cell(130.).small().tabular().child(used.map_or_else(
                || "not used yet".into(),
                |used| format!("{} · {}", used.requests, usd(used.usd)),
            )))
    }

    /// A provider set up: how its key is kept, its jobs, its last check.
    fn provider_row(
        saved: &Saved,
        provider: &AiProvider,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let vendor = known(&provider.vendor)?.vendor();
        let used_by = saved
            .jobs
            .iter()
            .filter(|chosen| {
                chosen
                    .as_deref()
                    .is_some_and(|c| c.split_once('/').is_some_and(|(v, _)| v == vendor))
            })
            .count();
        let kind = match provider.key_from {
            KeyFrom::Keychain => concat!("API key in ", crate::secrets::store_name!()),
            KeyFrom::Environment => "API key from the environment",
            KeyFrom::None if sequelizer_ai::group(vendor) == Group::OnThisMac => "On this Mac",
            KeyFrom::None => "No key",
        };
        let checked = provider.checked.as_ref().map_or_else(
            || "not checked".into(),
            |c| format!("✓ Checked {}", ago(c.at)),
        );
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(S3))
                .py(px(S2))
                .border_b_1()
                .border_color(rgb(palette.line))
                .child(
                    cell(170.)
                        .semibold()
                        .child(sequelizer_ai::display_name(vendor)),
                )
                .child(
                    cell(0.)
                        .small()
                        .text_color(rgb(palette.muted))
                        .child(format!(
                            "{kind} · used by {}",
                            units::count(u64::try_from(used_by).unwrap_or(0), "job", "jobs")
                        )),
                )
                .child(
                    cell(160.)
                        .small()
                        .text_color(rgb(palette.ok))
                        .child(checked),
                )
                .child(
                    Button::new(SharedString::from(format!("manage-{vendor}")), "Manage")
                        .small()
                        .render(palette)
                        .on_click(cx.listener(move |settings, _, window, cx| {
                            settings.show(Page::Provider(vendor), window, cx);
                        })),
                ),
        )
    }

    /// A provider found on this Mac, not set up.
    fn found_row(
        i: usize,
        vendor: &'static str,
        how: String,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        div()
            .flex()
            .items_center()
            .gap(px(S3))
            .py(px(S2))
            .child(
                cell(170.)
                    .semibold()
                    .child(sequelizer_ai::display_name(vendor)),
            )
            .child(cell(0.).small().text_color(rgb(palette.muted)).child(how))
            .child(
                cell(160.)
                    .small()
                    .text_color(rgb(palette.accent))
                    .child("Found, not set up"),
            )
            .child(
                Button::new(("set-up", i), "Set up")
                    .small()
                    .render(palette)
                    .on_click(cx.listener(move |settings, _, window, cx| {
                        settings.show(Page::Add(Some(vendor)), window, cx);
                    })),
            )
    }

    /// This month's spend against the limit, and changing the limit.
    fn limit_card(&self, saved: &Saved, palette: &Palette, cx: &Context<Self>) -> Div {
        let (_, this_month, next_month) = month(SystemTime::now());
        let spent = usd(saved.spend.total_usd());
        let edit = if self.editing_limit {
            div()
                .flex()
                .gap(px(S2))
                .child(div().w(px(140.)).child(self.limit.clone()))
                .child(
                    Button::new("limit-save", "Save")
                        .small()
                        .render(palette)
                        .on_click(cx.listener(|settings, _, _, cx| settings.save_limit(cx))),
                )
        } else {
            div().child(
                Button::new(
                    "limit-edit",
                    if saved.limit.is_some() {
                        "Change"
                    } else {
                        "Set a limit"
                    },
                )
                .small()
                .render(palette)
                .on_click(cx.listener(|settings, _, window, cx| {
                    let now = settings
                        .saved
                        .as_ref()
                        .and_then(|s| s.limit)
                        .map_or_else(String::new, |l| format!("{l}"));
                    settings.limit.update(cx, |field, cx| {
                        field.set_text(&now, cx);
                        field.focus_handle(cx).focus(window, cx);
                    });
                    settings.editing_limit = true;
                    cx.notify();
                })),
            )
        };
        card(palette)
            .child(heading(
                palette,
                "Monthly limit",
                format!(
                    "At the limit, AI pauses until 1 {next_month}. Everything else keeps working."
                ),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .child(div().flex_1().tabular().child(match saved.limit {
                        Some(limit) => format!(
                            "{spent} of {} since 1 {this_month} · resets 1 {next_month}",
                            usd(limit)
                        ),
                        None => format!("{spent} since 1 {this_month} · no limit set"),
                    }))
                    .child(edit),
            )
            .children(
                self.limit_error
                    .filter(|_| self.editing_limit)
                    .map(|why| div().caption().text_color(rgb(palette.danger)).child(why)),
            )
    }

    /// Every provider, grouped, and the form for the one picked.
    fn add(&self, picked: Option<&'static str>, palette: &Palette, cx: &Context<Self>) -> Div {
        let filter = self.filter.read(cx).text().to_lowercase();
        let all: Vec<&'static str> = sequelizer_ai::providers()
            .map(ProviderInfo::vendor)
            .filter(|vendor| {
                filter.is_empty()
                    || vendor.contains(&filter)
                    || sequelizer_ai::display_name(vendor)
                        .to_lowercase()
                        .contains(&filter)
            })
            .collect();
        let groups = [Group::Popular, Group::OnThisMac, Group::Cloud, Group::More]
            .into_iter()
            .filter_map(|group| {
                let tiles: Vec<_> = all
                    .iter()
                    .filter(|vendor| sequelizer_ai::group(vendor) == group)
                    .map(|vendor| self.vendor_tile(vendor, picked == Some(vendor), palette, cx))
                    .collect();
                (!tiles.is_empty()).then(|| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(S2))
                        .child(heading(palette, group.title(), group.note()))
                        .child(div().flex().flex_wrap().gap(px(S2)).children(tiles))
                })
            });
        div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(Self::back(palette, "AI", Page::Overview, cx))
            .child(self.title(
                palette,
                "Add a provider",
                "Anything rig supports. Pick one; you can add more later.",
            ))
            .when_some(picked, |d, vendor| d.child(self.form(vendor, palette, cx)))
            .child(
                card(palette)
                    .child(div().w(px(280.)).child(self.filter.clone()))
                    .children(groups),
            )
    }

    /// One provider in the add page's grid, with how it stands here.
    fn vendor_tile(
        &self,
        vendor: &'static str,
        selected: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let tag = if self.provider(vendor).is_some() {
            Some(("Set up", palette.ok))
        } else if vendor == "ollama" && matches!(self.ollama, Ollama::Running(_)) {
            Some(("Running", palette.ok))
        } else if ai::key_in_environment(vendor).is_some() {
            Some(("Found", palette.accent))
        } else {
            None
        };
        div()
            .id(SharedString::from(format!("vendor-{vendor}")))
            .w(px(208.))
            .px(px(S3))
            .py(px(S2))
            .rounded(px(RADIUS))
            .border_1()
            .border_color(rgb(if selected {
                palette.accent
            } else {
                palette.border
            }))
            .bg(rgb(palette.work))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(palette.hover)))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(S2))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .medium()
                    .child(sequelizer_ai::display_name(vendor)),
            )
            .when_some(tag, |d, (tag, color)| d.child(badge(tag, color)))
            .on_click(cx.listener(move |settings, _, window, cx| {
                settings.show(Page::Add(Some(vendor)), window, cx);
            }))
    }

    /// The models pulled into `vendor` on this Mac: Ollama's, once listed.
    fn pulled(&self, vendor: &str) -> &[LocalModel] {
        match &self.ollama {
            Ollama::Running(models) if vendor == "ollama" => models,
            _ => &[],
        }
    }

    /// How the local server stands, for the add form.
    fn local_state(&self, vendor: &str) -> String {
        if vendor == LLAMACPP {
            return "Expected at localhost:8080, where llama-server listens unless told otherwise. No key needed; nothing leaves this Mac.".to_owned();
        }
        match &self.ollama {
            Ollama::Looking { .. } => "Looking for it…".to_owned(),
            Ollama::Running(models) if models.is_empty() => {
                "It's running, with no models yet. Pull one first: ollama pull qwen3:8b".to_owned()
            }
            Ollama::Running(models) => format!(
                "Running at localhost:11434 with {}. No key needed; nothing leaves this Mac.",
                units::count(u64::try_from(models.len()).unwrap_or(0), "model", "models")
            ),
            Ollama::Absent => {
                "Not answering at localhost:11434. Open the Ollama app, or give its address."
                    .to_owned()
            }
        }
    }

    /// The key (or address) for `vendor`, and Check and add.
    fn form(&self, vendor: &'static str, palette: &Palette, cx: &Context<Self>) -> Div {
        let needs_key = known(vendor).is_some_and(ProviderInfo::needs_key);
        let model = self.check_model(vendor);
        let listed = model.as_deref().and_then(catalog_model);
        let model_name = listed.map_or_else(
            || model.as_deref().unwrap_or("its cheapest model").to_owned(),
            |m| m.display_name().to_owned(),
        );
        // The check's reply is at most 16 tokens; its prompt about 10.
        let cost = listed
            .and_then(ModelInfo::price_per_million)
            .map(|(input, output)| (10. * input + 16. * output) / 1e6);
        let key_note = format!(
            concat!(
                "{}Stored in ",
                crate::secrets::store_name!(),
                ", which only you can read."
            ),
            sequelizer_ai::key_page(vendor)
                .map_or_else(String::new, |page| format!("Get one at {page}. "))
        );
        card(palette)
            .child(div().headline().child(sequelizer_ai::display_name(vendor)))
            .when_some(ai::key_in_environment(vendor).filter(|_| needs_key), |d, env| {
                d.child(note(
                    palette,
                    format!(concat!("Found {env} in this app's environment. Use it as is (read at launch, never stored), or paste a key to keep in ", crate::secrets::store_name!(), "."), env = env),
                ))
            })
            .when(needs_key, |d| {
                d.child(labelled(palette, "API key", &self.key, key_note))
            })
            .when(sequelizer_ai::group(vendor) == Group::OnThisMac, |d| {
                d.child(note(palette, self.local_state(vendor)))
            })
            .child(labelled(
                palette,
                "Address",
                &self.address,
                "Leave empty for the usual one. Change it only for a company gateway or proxy that speaks the same API.",
            ))
            .child(note(
                palette,
                format!(
                    "Check sends one tiny request (“{}”) to {model_name}{}, and shows the provider's exact answer. Nothing is saved until it passes.",
                    sequelizer_ai::CHECK_PROMPT,
                    cost.map_or_else(String::new, |c| format!(", about {}", usd(c)))
                ),
            ))
            .when_some(self.failure(), |d, trouble| d.child(trouble_box(palette, trouble)))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(S2))
                    .child(
                        Button::new("add-cancel", "Cancel")
                            .render(palette)
                            .on_click(cx.listener(|settings, _, window, cx| {
                                settings.show(Page::Overview, window, cx);
                            })),
                    )
                    .child(self.check_button("add-check", "Check and add", vendor, palette, cx)),
            )
    }

    /// Check (and add, or save): disabled while a check runs.
    fn check_button(
        &self,
        id: &'static str,
        label: &'static str,
        vendor: &'static str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let running = matches!(self.checking, Checking::Running { .. });
        Button::new(id, if running { "Checking…" } else { label })
            .kind(Kind::Primary)
            .disabled(running)
            .render(palette)
            .on_click(cx.listener(move |settings, _, _, cx| {
                if !matches!(settings.checking, Checking::Running { .. }) {
                    settings.check(vendor, cx);
                }
            }))
    }

    /// One provider: where its key is, its last check, its address, its models.
    fn provider_page(
        &self,
        saved: &Saved,
        vendor: &'static str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let name = sequelizer_ai::display_name(vendor);
        let Some(provider) = self.provider(vendor) else {
            return div().child(Self::back(palette, "AI", Page::Overview, cx));
        };
        let local = sequelizer_ai::group(vendor) == Group::OnThisMac;
        div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(Self::back(palette, "All providers", Page::Overview, cx))
            .child(self.title(
                palette,
                name,
                "Its key, its check, its address, and the models it offers.",
            ))
            .child(self.provider_details(provider, vendor, palette, cx))
            .child(self.models_card(saved, vendor, palette, cx))
            .child(note(
                palette,
                if local {
                    format!("Requests go from this Mac to {name} on this Mac; nothing leaves it.")
                } else {
                    format!(
                        "Each request goes from this Mac to {name} over TLS. What it may contain is set per connection, in AI privacy."
                    )
                },
            ))
    }

    /// A provider's key, last check, address and environment.
    fn provider_details(
        &self,
        provider: &AiProvider,
        vendor: &'static str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let running = matches!(self.checking, Checking::Running { .. });
        let (key, environment) = key_words(provider.key_from, vendor);
        let check = provider.checked.as_ref().map_or_else(
            || "Not checked yet".to_owned(),
            |c| {
                format!(
                    "✓ Passed {} · {} replied “{}” in {} ms{}",
                    ago(c.at),
                    catalog_model(&c.model)
                        .map_or_else(|| c.model.to_string(), |m| m.display_name().to_owned()),
                    c.reply,
                    c.elapsed.as_millis(),
                    c.cost_usd
                        .map_or_else(String::new, |cost| format!(" · {}", usd(cost)))
                )
            },
        );
        let key_buttons = Self::key_buttons(provider.key_from, vendor, palette, cx);
        let check_again = Button::new(
            "check-again",
            if running {
                "Checking…"
            } else {
                "Check again"
            },
        )
        .small()
        .disabled(running)
        .render(palette)
        .on_click(cx.listener(move |settings, _, _, cx| {
            if !matches!(settings.checking, Checking::Running { .. }) {
                settings.check(vendor, cx);
            }
        }));
        card(palette)
            .child(detail_row(
                palette,
                "API key",
                div().flex_1().child(key),
                Some(key_buttons.into_any_element()),
            ))
            .when(self.replacing, |d| {
                d.child(
                    div()
                        .flex()
                        .gap(px(S2))
                        .items_center()
                        .child(div().flex_1().child(self.key.clone()))
                        .child(self.check_button(
                            "key-check",
                            "Check and save",
                            vendor,
                            palette,
                            cx,
                        )),
                )
            })
            .child(detail_row(
                palette,
                "Last check",
                div().flex_1().text_color(rgb(palette.ok)).child(check),
                (!self.replacing).then(|| check_again.into_any_element()),
            ))
            .when_some(self.failure(), |d, trouble| {
                d.child(trouble_box(palette, trouble))
            })
            .child(detail_row(
                palette,
                "Address",
                div().child(
                    provider
                        .address
                        .as_deref()
                        .map_or_else(|| "The usual one".to_owned(), str::to_owned),
                ),
                None,
            ))
            .when(sequelizer_ai::group(vendor) != Group::OnThisMac, |d| {
                d.child(detail_row(
                    palette,
                    "Environment",
                    note(palette, environment),
                    None,
                ))
            })
    }

    /// Replace (opens the key field) and Remove (the provider and its key).
    fn key_buttons(
        kept: KeyFrom,
        vendor: &'static str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .flex()
            .gap(px(S2))
            .when(kept != KeyFrom::None, |d| {
                d.child(
                    Button::new("key-replace", "Replace")
                        .small()
                        .render(palette)
                        .on_click(cx.listener(|settings, _, window, cx| {
                            settings.replacing = true;
                            settings.checking = Checking::Idle;
                            settings
                                .key
                                .update(cx, |field, cx| field.focus_handle(cx).focus(window, cx));
                            cx.notify();
                        })),
                )
            })
            .child(
                Button::new("key-remove", "Remove")
                    .small()
                    .render(palette)
                    .on_click(cx.listener(move |_, _, window, cx| {
                        Self::remove(vendor, window, cx);
                    })),
            )
    }

    /// The models `vendor` offers: the catalog's, or those pulled on this
    /// Mac. Older (deprecated) ones only when asked.
    fn model_rows(
        &self,
        vendor: &'static str,
        older: bool,
        spend: &AiSpend,
        job: Job,
    ) -> Vec<ModelRow> {
        let provider = sequelizer_ai::display_name(vendor);
        if vendor == LLAMACPP {
            return vec![ModelRow {
                reference: format!("{vendor}/{LLAMACPP_MODEL}"),
                name: "The model llama-server loaded".to_owned(),
                id: LLAMACPP_MODEL.to_owned(),
                provider,
                price: "free".into(),
                context: "—".into(),
                tools: true,
                month: spend.job(job.key()).is_some().then_some(0.0),
            }];
        }
        if sequelizer_ai::group(vendor) == Group::OnThisMac {
            return self
                .pulled(vendor)
                .iter()
                .map(|m| ModelRow {
                    reference: format!("{vendor}/{}", m.id),
                    name: m.id.to_string(),
                    id: m.id.to_string(),
                    provider,
                    price: "free".into(),
                    context: "—".into(),
                    // Ollama's list doesn't always say; the check finds out.
                    tools: m.calls_tools.unwrap_or(true),
                    month: spend.job(job.key()).is_some().then_some(0.0),
                })
                .collect();
        }
        sequelizer_ai::models(vendor)
            .filter(|m| older || !m.deprecated())
            .map(|m| ModelRow {
                reference: format!("{vendor}/{}", m.id()),
                name: m.display_name().to_owned(),
                id: m.id().to_owned(),
                provider,
                price: price(m),
                context: tokens(m.context_window()),
                tools: m.calls_tools(),
                month: month_on(spend, job, m),
            })
            .collect()
    }

    /// A provider's models, and the jobs each is used for.
    fn models_card(
        &self,
        saved: &Saved,
        vendor: &'static str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let local = sequelizer_ai::group(vendor) == Group::OnThisMac;
        let rows = self.model_rows(vendor, self.show_older, &saved.spend, Job::Answers);
        let older = if local {
            0
        } else {
            sequelizer_ai::models(vendor)
                .filter(|m| m.deprecated())
                .count()
        };
        let what = if local {
            "pulled on this Mac; pull more with ollama pull <name>".to_owned()
        } else if older > 0 && !self.show_older {
            format!(
                "{} current in the catalog; {older} older ones hidden",
                rows.len()
            )
        } else {
            format!("{} in the catalog", rows.len())
        };
        let used_for = |reference: &str| -> String {
            Job::ALL
                .into_iter()
                .zip(&saved.jobs)
                .filter(|(_, chosen)| chosen.as_deref() == Some(reference))
                .map(|(job, _)| job.title())
                .collect::<Vec<_>>()
                .join(" · ")
        };
        card(palette)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(heading(palette, "Models", what))
                    .when(older > 0, |d| {
                        d.child(
                            Button::new(
                                "show-older",
                                if self.show_older {
                                    "Hide older"
                                } else {
                                    "Show older"
                                },
                            )
                            .small()
                            .render(palette)
                            .on_click(cx.listener(
                                |settings, _, _, cx| {
                                    settings.show_older = !settings.show_older;
                                    cx.notify();
                                },
                            )),
                        )
                    }),
            )
            .child(header(
                palette,
                &[
                    ("Model", 0.),
                    ("Id", 220.),
                    ("Price in / out", 110.),
                    ("Context", 60.),
                    ("Tools", 50.),
                    ("Used for", 200.),
                ],
            ))
            .children(rows.into_iter().map(|row| {
                let used = used_for(&row.reference);
                div()
                    .flex()
                    .gap(px(S3))
                    .py(px(6.))
                    .border_b_1()
                    .border_color(rgb(palette.line))
                    .small()
                    .child(cell(0.).medium().child(row.name))
                    .child(
                        cell(220.)
                            .mono()
                            .text_color(rgb(palette.muted))
                            .child(row.id),
                    )
                    .child(cell(110.).tabular().child(row.price))
                    .child(cell(60.).tabular().child(row.context))
                    .child(tools_cell(palette, row.tools, palette.muted))
                    .child(cell(200.).text_color(rgb(palette.muted)).child(used))
            }))
    }

    /// The model for `job`: every current model of every provider set up.
    fn pick(&self, saved: &Saved, job: Job, palette: &Palette, cx: &Context<Self>) -> Div {
        let filter = self.filter.read(cx).text().to_lowercase();
        let chosen = saved.jobs.get(job_index(job)).and_then(Option::as_deref);
        let rows = saved
            .providers
            .iter()
            .filter_map(|p| known(&p.vendor).map(ProviderInfo::vendor))
            .flat_map(|vendor| self.model_rows(vendor, false, &saved.spend, job))
            .filter(|row| {
                filter.is_empty()
                    || row.name.to_lowercase().contains(&filter)
                    || row.reference.contains(&filter)
            })
            .enumerate()
            .map(|(i, row)| {
                let current = chosen == Some(row.reference.as_str());
                pick_row(i, row, job, current, palette, cx)
            });
        let used = saved.spend.job(job.key()).filter(|u| u.requests > 0);
        let estimate = used.map_or_else(
            || "From the providers you set up. Once this job has been used, each model shows what this month would have cost on it.".to_owned(),
            |used| {
                format!(
                    "From the providers you set up. The estimate replays this month's {} at each model's list price.",
                    units::count(used.requests, "request", "requests")
                )
            },
        );
        div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(Self::back(palette, "AI", Page::Overview, cx))
            .child(self.title(palette, "Choose a model", job.title()))
            .child(
                card(palette)
                    .child(note(palette, estimate))
                    .child(div().w(px(280.)).child(self.filter.clone()))
                    .child(header(
                        palette,
                        &[
                            ("Model", 0.),
                            ("Provider", 140.),
                            ("Price in / out", 110.),
                            ("Context", 60.),
                            ("Tools", 50.),
                            ("Your month", 90.),
                        ],
                    ))
                    .children(rows),
            )
            .when(job.needs_tools(), |d| {
                d.child(note(
                    palette,
                    "Models that can't call tools are listed but can't be picked for this job: the assistant reads the catalog and runs read-only queries through tools.",
                ))
            })
    }
}

/// The page `SEQUELIZER_DEV_SETTINGS` names, for screenshots.
pub fn dev_page(text: &str) -> Option<Page> {
    let vendor = |v: &str| known(v).map(ProviderInfo::vendor);
    match text.split_once(':') {
        None if text == "ai" => Some(Page::Overview),
        None if text == "add" => Some(Page::Add(None)),
        None if text == "access" => Some(Page::Access),
        None if text == "privacy" => Some(Page::Privacy),
        None if text == "environments" => Some(Page::Environments),
        Some(("login", id)) => id.parse().ok().map(Page::Login),
        Some(("add", v)) => vendor(v).map(|v| Page::Add(Some(v))),
        Some(("provider", v)) => vendor(v).map(Page::Provider),
        Some(("pick", job)) => Job::from_key(job).map(Page::Pick),
        _ => None,
    }
}

const fn job_index(job: Job) -> usize {
    match job {
        Job::Answers => 0,
        Job::Review => 1,
        Job::Memory => 2,
    }
}

/// Where a provider's key comes from, and whether the environment has
/// one too, as Settings says them.
fn key_words(from: KeyFrom, vendor: &'static str) -> (String, String) {
    let key = match from {
        KeyFrom::Keychain => concat!("In ", crate::secrets::store_name!()).to_owned(),
        KeyFrom::Environment => format!(
            "Read from {} when Sequelizer opens; never stored",
            ai::key_in_environment(vendor).unwrap_or("the environment")
        ),
        KeyFrom::None => "None needed".into(),
    };
    let environment = match (ai::key_in_environment(vendor), from) {
        (Some(env), KeyFrom::Keychain) => format!(
            concat!(
                "{env} is set too. The key in ",
                crate::secrets::store_name!(),
                " wins."
            ),
            env = env
        ),
        (Some(env), _) => format!("{env} is set."),
        (None, _) => "No key for it in this app's environment.".to_owned(),
    };
    (key, environment)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_typed_limit_is_dollars_or_nothing() {
        use super::parse_limit;
        assert_eq!(parse_limit(" $20 "), Ok(Some(20.)));
        assert_eq!(parse_limit("1,500.50"), Ok(Some(1500.5)));
        assert_eq!(parse_limit("0"), Ok(Some(0.)));
        assert_eq!(parse_limit(""), Ok(None));
        assert_eq!(parse_limit("$"), Ok(None));
        for bad in ["twenty", "-5", "1e400", "NaN", "250000"] {
            assert!(parse_limit(bad).is_err(), "{bad}");
        }
    }

    use super::*;

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    #[test]
    fn months_start_on_the_first_and_name_the_next() {
        // 2026-12-08T14:02:00Z
        let (first, this, next) = month(at(1_796_738_520));
        assert_eq!((this, next), ("Dec", "Jan"));
        // 2026-12-01T00:00:00Z
        assert_eq!(first, at(1_796_083_200));
        // 2024-02-29T23:59:59Z: a leap day.
        let (first, this, next) = month(at(1_709_251_199));
        assert_eq!((this, next), ("Feb", "Mar"));
        assert_eq!(first, at(1_706_745_600));
    }

    #[test]
    fn money_is_cents_unless_tiny() {
        assert_eq!(usd(0.0), "$0");
        assert_eq!(usd(6.53), "$6.53");
        assert_eq!(usd(0.000_002), "under $0.01");
        assert_eq!(usd(0.0175), "$0.02");
    }

    #[test]
    fn context_sizes_read_as_people_say_them() {
        assert_eq!(tokens(Some(1_000_000)), "1 M");
        assert_eq!(tokens(Some(1_050_000)), "1.05 M");
        assert_eq!(tokens(Some(400_000)), "400 k");
        assert_eq!(tokens(None), "—");
    }

    #[test]
    fn job_indexes_follow_the_list() {
        for (i, job) in Job::ALL.into_iter().enumerate() {
            assert_eq!(job_index(job), i);
        }
    }
}
