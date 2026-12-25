//! Settings, a page over the window: General (whether AI is on, who answers
//! and what it may do on each connection), Environments, Shortcuts and
//! Licences. A provider is added only after one tiny request to it passes;
//! its key goes where Sequelizer keeps its secrets, never to its own file.
//!
//! Nothing here touches the network until the page is open: Ollama is
//! looked for when it opens, and a provider is asked only when the person
//! presses Check.

mod access;
mod environments;
mod general;

pub use general::ON_OFF;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{
    AnyElement, App, Context, Div, Entity, FocusHandle, Focusable, IntoElement, ParentElement,
    Render, SharedString, Styled, Subscription, Task, Window, div, prelude::*, px, rgb,
};
use sequelizer_ai::{ANSWERS, Checked, Group, LocalModel, ModelInfo, ProviderInfo, Trouble};
use sequelizer_store::{AiProvider, AiSpend, KeyFrom};

use crate::ai::{self, Key};
use crate::ai_switch;
use crate::assets::Icon;
use crate::field::{FieldEvent, TextField};
use crate::io::Io;
use crate::licences::Licences;
use crate::local::Local;
use crate::shortcuts::Shortcuts;
use crate::theme::size::{ICON, LIST, LIST_ROW, PAGE, RADIUS, RADIUS_LARGE, S1, S2, S3, S4, S6};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, badge, icon};
use crate::units;

/// How wide a page's cards are: past it, a row's name and its control are
/// too far apart to read as one.
pub(crate) const WIDE: f32 = 720.;
/// The model pages have tables, which take more.
const TABLES: f32 = 960.;
/// What Settings shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    /// AI: its switches, who answers, and each connection.
    General,
    /// Every provider, and the form for the one picked.
    Add(Option<&'static str>),
    /// One provider: its key, its last check, its models.
    Provider(&'static str),
    /// The model that answers.
    Pick,
    /// What the AI may do on one saved connection, and what it is sent;
    /// `None` is the one the window is on, which only Converse knows.
    Connection(Option<i64>),
    /// The person's environments: names, order, kinds and colours.
    Environments,
    Shortcuts,
    Licences,
}

impl Page {
    /// The section it is in, as the list beside says.
    const fn section(self) -> Self {
        match self {
            Self::General | Self::Add(_) | Self::Provider(_) | Self::Pick | Self::Connection(_) => {
                Self::General
            }
            one => one,
        }
    }

    /// Whether it says how AI stands: only the switch is shown while off.
    const fn is_ai(self) -> bool {
        matches!(self.section(), Self::General)
    }
}

/// What the store holds for the section, read when the window opens and
/// after every change.
struct Saved {
    providers: Vec<AiProvider>,
    /// Those whose key isn't here.
    keyless: Vec<Box<str>>,
    /// The model that answers, `vendor/model`.
    model: Option<Box<str>>,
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
    /// AI is off: not looked for.
    Unasked,
    Looking {
        _task: Task<()>,
    },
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
    /// What the AI may read on one connection, being changed in place.
    scoping: Option<access::Scoping>,
    environments: environments::EnvironmentsPage,
    /// Made as they are first shown.
    shortcuts: Option<Entity<Shortcuts>>,
    licences: Option<Entity<Licences>>,
    _switched: Subscription,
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
pub(crate) fn parse_limit(typed: &str) -> Result<Option<f64>, &'static str> {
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

pub(crate) fn usd(amount: f64) -> String {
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
pub(crate) fn price(model: ModelInfo<'_>) -> String {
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
pub(crate) fn catalog_model(reference: &str) -> Option<ModelInfo<'static>> {
    let (vendor, id) = reference.split_once('/')?;
    if sequelizer_ai::group(vendor) == Group::OnThisMac {
        return None;
    }
    sequelizer_ai::models(vendor).find(|model| model.id() == id)
}

/// What a month of `job`'s use would cost on `model`, from this month's
/// requests and their average tokens. `None` before the job was used.
fn month_on(spend: &AiSpend, model: ModelInfo<'_>) -> Option<f64> {
    let used = spend.job(ANSWERS).filter(|used| used.requests > 0)?;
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
    pub fn new(page: Page, window: &Window, cx: &mut Context<Self>) -> Self {
        let field = |text: &str, placeholder: &'static str, cx: &mut Context<Self>| {
            cx.new(|cx| TextField::new(text, cx).with_placeholder(placeholder))
        };
        let key = cx.new(|cx| {
            TextField::new("", cx)
                .secret()
                .mono()
                .with_placeholder("Paste a key")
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
        // Nothing is looked for while AI is off; turned on here, it is.
        let ollama = if ai_switch::in_app(cx) {
            Self::look_for_ollama(cx)
        } else {
            Ollama::Unasked
        };
        let switched = cx.observe_global::<ai_switch::Switches>(|settings, cx| {
            if ai_switch::in_app(cx) && matches!(settings.ollama, Ollama::Unasked) {
                settings.ollama = Self::look_for_ollama(cx);
            }
            cx.notify();
        });
        let mut settings = Self {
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
            scoping: None,
            environments: environments::EnvironmentsPage::new(rename, add),
            shortcuts: None,
            licences: None,
            _switched: switched,
            _events: events,
        };
        settings.open(page, cx);
        Self::reload(cx);
        settings
    }

    /// Makes what `page` draws, where it isn't Settings' own.
    fn open(&mut self, page: Page, cx: &mut Context<Self>) {
        match page {
            // Made each time: the AI's keys are listed only while it is on.
            Page::Shortcuts => self.shortcuts = Some(cx.new(Shortcuts::new)),
            Page::Licences if self.licences.is_none() => {
                self.licences = Some(cx.new(Licences::new));
            }
            _ => {}
        }
    }

    /// Shows `page`, clearing what the last one typed.
    pub fn show(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.open(page, cx);
        self.page = page;
        self.raise = None;
        self.scoping = None;
        self.environments.reset();
        self.checking = Checking::Idle;
        self.replacing = false;
        self.editing_limit = false;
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
    /// for `SEQUELIZER_DEV_AI_RAISE=<id>:read|draft-writes|rows|scope:<text>`,
    /// or `<id>:limit` to open what the AI may read on it.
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
        if what == "limit" {
            self.show(Page::Connection(Some(id)), window, cx);
            self.edit_scope(id, window, cx);
            return;
        }
        let change = match what {
            "rows" => access::Change::Privacy(sequelizer_engine::AiPrivacy {
                sample_rows: sequelizer_engine::SAMPLE_ROWS,
                ..conn.ai.privacy
            }),
            scope if scope.starts_with("scope:") => {
                match sequelizer_engine::AiScope::parse(scope.trim_start_matches("scope:")) {
                    Ok(scope) => access::Change::Scope(scope),
                    Err(_) => return,
                }
            }
            level => match sequelizer_engine::AiAccess::from_key(level) {
                Some(level) => access::Change::Access(level),
                None => return,
            },
        };
        self.show(Page::Connection(Some(id)), window, cx);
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
            let providers = store.ai_providers()?;
            Ok::<_, sequelizer_store::Error>(Saved {
                keyless: ai::without_keys(&providers),
                providers,
                model: store.ai_job_model(ANSWERS)?,
                limit: store.ai_limit_usd()?,
                spend: store.ai_spend_since(since)?,
                connections: store
                    .connections()?
                    .into_iter()
                    .map(|saved| {
                        let ai = store.connection_ai(saved.id, saved.environment.protection)?;
                        // A connection never read has no schemas to offer.
                        let schemas = store
                            .cached_schemas(sequelizer_store::Scope {
                                connection: &saved.name,
                                database: &saved.database,
                            })
                            .unwrap_or_default()
                            .into();
                        Ok(access::Conn { saved, ai, schemas })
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
                    keyless: Vec::new(),
                    model: None,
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

    /// Whether `vendor` is set up with a key that isn't here.
    fn lacks_key(&self, vendor: &str) -> bool {
        let saved = self.saved.as_ref();
        saved.is_some_and(|saved| saved.keyless.iter().any(|v| **v == *vendor))
    }

    /// Whether `vendor`'s page has a field for its key: Replace was
    /// pressed, or there is none here to use.
    fn wants_key(&self, vendor: &str) -> bool {
        self.replacing || self.lacks_key(vendor)
    }

    /// The model a check asks of `vendor`.
    fn check_model(&self, vendor: &'static str) -> Option<String> {
        ai::check_model_for(vendor, self.pulled(vendor))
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
        } else if let Some(provider) = self.provider(vendor).filter(|_| !self.wants_key(vendor)) {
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
        let kept = key.kept();
        let address = Some(self.address.read(cx).text().trim())
            .filter(|a| !a.is_empty())
            .map(Box::from);
        let keep_address = address.clone();
        let io = cx.global::<Io>();
        // The key is kept only once the check passes.
        let checking = ai::check_keeping(io, vendor, &model, key, address, ai::keep_in_secrets);
        self.key.update(cx, |field, cx| field.set_text("", cx));
        let task = cx.spawn(async move |settings, cx| {
            let checked = checking.await;
            settings
                .update(cx, |settings, cx| match checked {
                    Ok(checked) => Self::keep(vendor, kept, keep_address, &model, &checked, cx),
                    Err(trouble) => {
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
        vendor: &'static str,
        kept: KeyFrom,
        address: Option<Box<str>>,
        model: &str,
        checked: &Checked,
        cx: &Context<Self>,
    ) {
        let keeping =
            ai::keep_provider(cx.global::<Local>(), vendor, kept, address, model, checked);
        cx.spawn(async move |settings, cx| {
            let kept = keeping.await;
            settings
                .update(cx, |settings, cx| {
                    match kept {
                        Ok(()) => {
                            settings.checking = Checking::Idle;
                            settings.replacing = false;
                            settings.page = Page::Provider(vendor);
                        }
                        Err(trouble) => settings.checking = Checking::Failed(trouble),
                    }
                    Self::reload(cx);
                    // Who answers may differ now, in every window.
                    cx.defer(crate::windows::saved_changed);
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
                    settings.show(Page::General, window, cx);
                    if let Err(trouble) = forgot {
                        settings.checking = Checking::Failed(trouble);
                    } else if let Some(Err(error)) = removed {
                        settings.checking = Checking::Failed(Trouble::new(error.to_string(), ""));
                    }
                    Self::reload(cx);
                    // Who answers may differ now, in every window.
                    cx.defer(crate::windows::saved_changed);
                })
                .ok();
        })
        .detach();
    }

    fn choose(model: String, window: &Window, cx: &Context<Self>) {
        let choosing = cx
            .global::<Local>()
            .ask(move |store| store.set_ai_job_model(ANSWERS, &model));
        cx.spawn_in(window, async move |settings, cx| {
            choosing.await;
            settings
                .update_in(cx, |settings, window, cx| {
                    settings.show(Page::General, window, cx);
                    Self::reload(cx);
                    // Who answers may differ now, in every window.
                    cx.defer(crate::windows::saved_changed);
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
        let palette = theme::palette(cx);
        let wide = matches!(self.page, Page::Pick | Page::Provider(_) | Page::Add(_));
        // Licences scrolls its own list, and draws only what is in view.
        let whole = matches!(self.page, Page::Licences);
        let content = self.content(palette, cx);
        div()
            .ui()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .bg(rgb(palette.page))
            .text_color(rgb(palette.work_text))
            .body()
            .child(self.side(palette, cx))
            .child(if whole {
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(content)
                    .into_any_element()
            } else {
                div()
                    .id("settings-content")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_y_scroll()
                    .px(px(PAGE))
                    .pb(px(S6))
                    .child(
                        div()
                            .max_w(px(if wide { TABLES } else { WIDE }))
                            .child(content),
                    )
                    .into_any_element()
            })
    }
}

/// A page's name over it, and what it is for.
pub(crate) fn title(
    palette: &Palette,
    title: impl Into<SharedString>,
    sub: impl Into<SharedString>,
) -> Div {
    let sub: SharedString = sub.into();
    div()
        .pt(px(S4))
        .pb(px(S1))
        .flex()
        .flex_col()
        .child(div().heading().child(title.into()))
        .when(!sub.is_empty(), |d| {
            d.child(div().text_color(rgb(palette.muted)).child(sub))
        })
}

/// A white card whose rows run from side to side.
pub(crate) fn sheet(palette: &Palette) -> Div {
    div()
        .rounded(px(RADIUS_LARGE))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.work))
        .overflow_hidden()
}

/// A row of a sheet, a hairline over it.
pub(crate) fn row(palette: &Palette) -> Div {
    div()
        .min_h(px(44.))
        .px(px(S4))
        .flex()
        .items_center()
        .gap(px(S3))
        .border_t_1()
        .border_color(rgb(palette.line))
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
    current: bool,
    palette: &Palette,
    cx: &Context<Settings>,
) -> impl IntoElement + use<> {
    let pickable = row.tools;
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
                    Settings::choose(reference.clone(), window, cx);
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
use crate::ai::{LLAMACPP, LLAMACPP_MODEL};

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
    /// The page shown.
    fn content(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        // Entity handles are cheap references.
        match self.page {
            Page::Shortcuts => return div().children(self.shortcuts.clone()).into_any_element(),
            Page::Licences => {
                return div()
                    .size_full()
                    .children(self.licences.clone())
                    .into_any_element();
            }
            _ => {}
        }
        // Not read yet: a moment.
        let Some(saved) = &self.saved else {
            return div().into_any_element();
        };
        if self.page.is_ai() && ai_switch::read(cx).is_none() {
            return div().into_any_element();
        }
        let page = match self.page {
            Page::Environments => self.environments_page(saved, palette, cx),
            _ if !ai_switch::in_app(cx) => self.general(saved, palette, cx),
            Page::Add(picked) => self.add(picked, palette, cx),
            Page::Provider(vendor) => self.provider_page(saved, vendor, palette, cx),
            Page::Pick => self.pick(saved, palette, cx),
            Page::Connection(id) => match id.and_then(|id| self.conn(id)) {
                Some(conn) => self.connection_page(conn, palette, cx),
                None => self.general(saved, palette, cx),
            },
            Page::General | Page::Shortcuts | Page::Licences => self.general(saved, palette, cx),
        };
        page.into_any_element()
    }

    /// The four sections, as every list beside a page is drawn.
    fn side(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let here = self.page.section();
        let rows = [
            (Page::General, "settings-general", "General", Icon::Gear),
            (
                Page::Environments,
                "settings-environments",
                "Environments",
                Icon::Stack,
            ),
            (
                Page::Shortcuts,
                "settings-shortcuts",
                "Shortcuts",
                Icon::Cells,
            ),
            (Page::Licences, "settings-licences", "Licences", Icon::File),
        ];
        let rows = rows.map(|(page, id, name, which)| {
            let on = page == here;
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .h(px(LIST_ROW))
                .px(px(S2))
                .flex()
                .items_center()
                .gap(px(S2))
                .rounded(px(RADIUS))
                .cursor_pointer()
                .text_color(rgb(palette.tree_text))
                .when(on, |d| d.bg(rgb(palette.selection)).medium())
                .when(!on, |d| d.hover(|s| s.bg(rgb(palette.hover_side))))
                .child(icon(which, ICON, palette.rail_ink))
                .child(name)
                .on_click(cx.listener(move |settings, _, window, cx| {
                    settings.show(page, window, cx);
                }))
        });
        div()
            .w(px(LIST))
            .flex_none()
            .h_full()
            .px(px(S2))
            .pt(px(S3))
            .bg(rgb(palette.tree))
            .border_r_1()
            .border_color(rgb(palette.line))
            .children(rows)
    }

    /// Back to what a page was opened from.
    fn back(palette: &Palette, to: Page, cx: &Context<Self>) -> impl IntoElement + use<> {
        div().pt(px(S3)).mb(px(-S4)).flex().child(
            Button::new("settings-back", "General")
                .kind(Kind::Quiet)
                .icon(Icon::ChevronLeft)
                .small()
                .render(palette)
                .debug_selector(|| "settings-back".to_owned())
                .on_click(cx.listener(move |settings, _, window, cx| {
                    settings.show(to, window, cx);
                })),
        )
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

    /// The last check's failure, if it failed.
    const fn failure(&self) -> Option<&Trouble> {
        match &self.checking {
            Checking::Failed(trouble) => Some(trouble),
            _ => None,
        }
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
            .child(Self::back(palette, Page::General, cx))
            .child(title(
                palette,
                "Add a provider",
                "Pick one; you can add more later.",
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
            Ollama::Unasked | Ollama::Looking { .. } => "Looking for it…".to_owned(),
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
                                settings.show(Page::General, window, cx);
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
            return div().child(Self::back(palette, Page::General, cx));
        };
        let local = sequelizer_ai::group(vendor) == Group::OnThisMac;
        div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(Self::back(palette, Page::General, cx))
            .child(title(palette, name, "Its key, its last check and the models it offers."))
            .child(self.provider_details(provider, vendor, palette, cx))
            .child(self.models_card(saved, vendor, palette, cx))
            .child(note(
                palette,
                if local {
                    format!("Requests go from this Mac to {name} on this Mac; nothing leaves it.")
                } else {
                    format!(
                        "Each request goes from this Mac to {name} over TLS. What it may contain is set for each connection, in General."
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
        let lacks = self.lacks_key(vendor);
        let key = if lacks {
            "Needed again: Sequelizer doesn't have it any more".to_owned()
        } else {
            key
        };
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
        // The field is there already where the key is gone.
        let replaces = provider.key_from != KeyFrom::None && !lacks;
        let key_buttons = Self::key_buttons(replaces, vendor, palette, cx);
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
            .when(self.wants_key(vendor), |d| {
                d.child(
                    div()
                        .flex()
                        .gap(px(S2))
                        .items_center()
                        .child(
                            div()
                                .debug_selector(|| "key-field".to_owned())
                                .flex_1()
                                .child(self.key.clone()),
                        )
                        .child(self.check_button(
                            "key-check",
                            "Check and save",
                            vendor,
                            palette,
                            cx,
                        )),
                )
            })
            // A check of a key that is gone says nothing of the next one.
            .when(!lacks, |d| {
                d.child(detail_row(
                    palette,
                    "Last check",
                    div().flex_1().text_color(rgb(palette.ok)).child(check),
                    (!self.replacing).then(|| check_again.into_any_element()),
                ))
            })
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
        replaces: bool,
        vendor: &'static str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .flex()
            .gap(px(S2))
            .when(replaces, |d| {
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
    fn model_rows(&self, vendor: &'static str, older: bool, spend: &AiSpend) -> Vec<ModelRow> {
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
                month: spend.job(ANSWERS).is_some().then_some(0.0),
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
                    month: spend.job(ANSWERS).is_some().then_some(0.0),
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
                month: month_on(spend, m),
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
        let rows = self.model_rows(vendor, self.show_older, &saved.spend);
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
        let used_for = |reference: &str| {
            let answers = saved.model.as_deref() == Some(reference);
            if answers { "Answers" } else { "" }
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
    fn pick(&self, saved: &Saved, palette: &Palette, cx: &Context<Self>) -> Div {
        let filter = self.filter.read(cx).text().to_lowercase();
        let chosen = saved.model.as_deref();
        let rows = saved
            .providers
            .iter()
            .filter_map(|p| known(&p.vendor).map(ProviderInfo::vendor))
            .flat_map(|vendor| self.model_rows(vendor, false, &saved.spend))
            .filter(|row| {
                filter.is_empty()
                    || row.name.to_lowercase().contains(&filter)
                    || row.reference.contains(&filter)
            })
            .enumerate()
            .map(|(i, row)| {
                let current = chosen == Some(row.reference.as_str());
                pick_row(i, row, current, palette, cx)
            });
        let used = saved.spend.job(ANSWERS).filter(|u| u.requests > 0);
        let estimate = used.map_or_else(
            || "From the providers you set up. Once one has answered, each model shows what this month would have cost on it.".to_owned(),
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
            .child(Self::back(palette, Page::General, cx))
            .child(title(palette, "Choose a model", "It answers in Converse and writes SQL in the editor."))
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
            .child(note(
                    palette,
                    "Models that can't call tools are listed but can't be picked: the assistant reads the catalog and runs read-only queries through tools.",
            ))
    }
}

/// The page `SEQUELIZER_DEV_SETTINGS` names, for screenshots.
pub fn dev_page(text: &str) -> Option<Page> {
    let vendor = |v: &str| known(v).map(ProviderInfo::vendor);
    match text.split_once(':') {
        None if text == "ai" || text == "general" => Some(Page::General),
        None if text == "add" => Some(Page::Add(None)),
        None if text == "pick" => Some(Page::Pick),
        None if text == "environments" => Some(Page::Environments),
        None if text == "shortcuts" => Some(Page::Shortcuts),
        None if text == "licences" => Some(Page::Licences),
        Some(("add", v)) => vendor(v).map(|v| Page::Add(Some(v))),
        Some(("provider", v)) => vendor(v).map(Page::Provider),
        Some(("connection", id)) => id.parse().ok().map(|id| Page::Connection(Some(id))),
        _ => None,
    }
}

/// Where a provider's key comes from, and whether the environment has
/// one too, as Settings says them.
fn key_words(from: KeyFrom, vendor: &'static str) -> (String, String) {
    let key = match from {
        KeyFrom::Keychain => "Kept on this Mac".to_owned(),
        KeyFrom::Environment => format!(
            "Read from {} when Sequelizer opens; never stored",
            ai::key_in_environment(vendor).unwrap_or("the environment")
        ),
        KeyFrom::None => "None needed".into(),
    };
    let environment = match (ai::key_in_environment(vendor), from) {
        (Some(env), KeyFrom::Keychain) => {
            format!("{env} is set too. The key kept here is the one used.")
        }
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

    fn until(
        cx: &mut gpui::VisualTestContext,
        what: &str,
        done: impl Fn(&mut gpui::VisualTestContext) -> bool,
    ) {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            if done(cx) {
                return;
            }
            assert!(std::time::Instant::now() < deadline, "waited for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn press(selector: &'static str, cx: &mut gpui::VisualTestContext) {
        let at = cx.debug_bounds(selector).expect(selector).center();
        cx.simulate_click(at, gpui::Modifiers::none());
    }

    /// Settings on `page`, on a store of its own.
    fn opened(
        page: Page,
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<Settings>, &mut gpui::VisualTestContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            cx.set_global(Io::start().unwrap());
            cx.set_global(Local::start(None).unwrap());
            ai_switch::start(cx);
        });
        cx.add_window_view(|window, cx| Settings::new(page, window, cx))
    }

    /// The environments: one added in the last row, given a colour, and
    /// dragged to where work goes through it.
    #[gpui::test]
    fn environments_are_added_coloured_and_moved(cx: &mut gpui::TestAppContext) {
        let (settings, cx) = opened(Page::Environments, cx);
        until(cx, "the environments", |cx| {
            cx.debug_bounds("env-new").is_some()
        });
        let names = |cx: &gpui::VisualTestContext| {
            settings.read_with(cx, |settings, _| {
                let all = settings.saved.iter().flat_map(|saved| &saved.environments);
                all.map(|e| (e.id, e.name.to_string(), e.hue))
                    .collect::<Vec<_>>()
            })
        };
        let before = names(cx);
        press("env-new", cx);
        cx.run_until_parked();
        settings.update(cx, |settings, cx| {
            settings
                .environments
                .add_field()
                .update(cx, |field, cx| field.set_text("uat", cx));
        });
        cx.run_until_parked();
        press("env-add", cx);
        until(cx, "uat", |cx| names(cx).len() == before.len() + 1);
        let of = |cx: &gpui::VisualTestContext| {
            let all = names(cx);
            let at = all.iter().position(|(_, name, _)| name == "uat").unwrap();
            (at, all[at].0, all[at].2)
        };
        let (at, id, hue) = of(cx);
        assert!(at > 0);
        assert!(cx.debug_bounds("env-new").is_some(), "the row is back");

        let leak = |text: String| -> &'static str { text.leak() }; // a test's selector
        press(leak(format!("env-colour-{id}")), cx);
        cx.run_until_parked();
        let other = sequelizer_engine::Hue::ALL
            .into_iter()
            .find(|h| *h != hue)
            .unwrap();
        press(leak(format!("env-hue-{id}-{}", other.key())), cx);
        until(cx, "its colour", |cx| of(cx).2 == other);

        let from = cx
            .debug_bounds(leak(format!("env-grip-{id}")))
            .unwrap()
            .center();
        let first = names(cx)[0].0;
        let to = cx
            .debug_bounds(leak(format!("env-grip-{first}")))
            .unwrap()
            .center();
        let (left, none) = (gpui::MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_mouse_down(from, left, none);
        cx.simulate_mouse_move(from + gpui::point(px(0.), px(-8.)), left, none);
        cx.simulate_mouse_move(to, left, none);
        cx.simulate_mouse_up(to, left, none);
        until(cx, "it first", |cx| of(cx).0 == 0);
    }

    /// Licences is searched, and a name is pressed for its notice.
    #[gpui::test]
    fn a_licence_is_read_and_gone_back_from(cx: &mut gpui::TestAppContext) {
        let (settings, cx) = opened(Page::Shortcuts, cx);
        cx.run_until_parked();
        press("settings-licences", cx);
        cx.run_until_parked();
        press("licence-2", cx);
        cx.run_until_parked();
        assert!(cx.debug_bounds("licence-2").is_none());
        press("licences-back", cx);
        cx.run_until_parked();
        assert!(cx.debug_bounds("licence-2").is_some());
        press("settings-general", cx);
        until(cx, "General", |cx| cx.debug_bounds("ai-app-1").is_some());
        assert_eq!(
            settings.read_with(cx, |settings, _| settings.page),
            Page::General
        );
    }

    /// Set up AI, for a provider whose key isn't here: its page asks for
    /// the key as soon as it is read, with nothing to press first.
    #[gpui::test]
    fn a_lost_key_is_asked_for_at_once(cx: &mut gpui::TestAppContext) {
        let (_, cx) = opened(Page::General, cx);
        let (kept, heard) = std::sync::mpsc::channel();
        cx.update(|_, cx| {
            // Heard over the channel: the store does it either way.
            drop(cx.global::<Local>().ask(move |store| {
                let check = sequelizer_store::Check {
                    at: at(1_796_738_520),
                    model: "none".into(),
                    reply: "ok".into(),
                    elapsed: Duration::from_millis(1),
                    cost_usd: None,
                };
                // One nobody here has a key for.
                let keeping = store.keep_ai_provider("hyperbolic", KeyFrom::Keychain, None, &check);
                kept.send(keeping.is_ok()).ok();
            }));
        });
        assert!(heard.recv_timeout(Duration::from_secs(10)).unwrap());
        let (_, cx) = cx
            .add_window_view(|window, cx| Settings::new(Page::Provider("hyperbolic"), window, cx));
        until(cx, "a field for the key", |cx| {
            cx.debug_bounds("key-field").is_some()
        });
    }

    /// The app's switch, from Settings: off, the section shows it alone
    /// and nothing is looked for; on again, everything is back.
    #[gpui::test]
    fn ai_is_turned_off_for_the_whole_app_here(cx: &mut gpui::TestAppContext) {
        let (settings, cx) = opened(Page::General, cx);
        until(cx, "the switch", |cx| cx.debug_bounds("ai-app-1").is_some());
        assert!(cx.read(ai_switch::in_app));

        press("ai-app-1", cx);
        assert!(!cx.read(ai_switch::in_app), "at once");
        // A page that would send something shows the switch instead.
        settings.update_in(cx, |settings, window, cx| {
            settings.show(Page::Add(Some("ollama")), window, cx);
        });
        until(cx, "the switch alone", |cx| {
            cx.debug_bounds("ai-app-0").is_some()
        });

        press("ai-app-0", cx);
        until(cx, "it kept", |cx| cx.read(ai_switch::in_app));
        until(cx, "the page asked for", |cx| {
            cx.debug_bounds("ai-app-0").is_none()
        });
    }
}
