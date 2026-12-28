//! Adding a provider, and the page of one set up. A hosted one needs a
//! key; a server of the person's own its address, and it says itself which
//! models it has: one is picked to answer. Nothing is kept until a tiny
//! request to it passes.

use gpui::{
    AnyElement, Context, Div, Focusable as _, IntoElement, ParentElement, SharedString, Styled,
    div, prelude::*, px, rgb,
};
use sequelizer_ai::{
    Cause, Checked, Group, Lists, LocalModel, ModelInfo, ProviderInfo, Trouble, address_of,
    is_open, lists, needs_address,
};
use sequelizer_store::{AiProvider, KeyFrom};

use super::account::account_words;
use super::{
    Changing, Checking, ModelRow, Nearby, Page, Saved, Settings, ago, card, catalog_model, cell,
    detail_row, heading, key_words, known, labelled, note, price, title, trouble_box, usd,
};
use crate::ai::{self, Key};
use crate::io::Io;
use crate::local::Local;
use crate::theme::Palette;
use crate::theme::size::{LIST_ROW, RADIUS, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, badge};
use crate::units;

/// The most models listed to pick from at once: more are found by name.
const LISTED: usize = 12;

/// What is typed for a provider about to be asked.
struct Typed {
    key: Key,
    address: Option<Box<str>>,
}

impl Settings {
    // ---- Asking ----

    /// Asks every server set up which models it has.
    pub(super) fn ask_servers(&mut self, cx: &Context<Self>) {
        let Some(saved) = &self.saved else {
            return;
        };
        self.serving = saved
            .providers
            .iter()
            .filter_map(|provider| Some((known(&provider.vendor)?.vendor(), provider)))
            .filter(|(vendor, _)| lists(vendor) == Lists::Server && !self.lacks_key(vendor))
            .map(|(vendor, provider)| {
                let key = Key::from_kept(provider.key_from);
                // The request's own copy.
                let asking = ai::served(cx.global::<Io>(), vendor, key, provider.address.clone());
                cx.spawn(async move |settings, cx| {
                    // One that isn't running lists none; its check says why.
                    let models = asking.await.unwrap_or_default();
                    settings
                        .update(cx, |settings, cx| {
                            settings.served.put(vendor, models);
                            cx.notify();
                        })
                        .ok();
                })
            })
            .collect();
    }

    /// The models the server of `vendor` has, once it said.
    pub(super) fn pulled(&self, vendor: &str) -> &[LocalModel] {
        match self.served.of(vendor) {
            [] => self.running(vendor),
            served => served,
        }
    }

    /// What `vendor`, set up, can be asked for.
    pub(super) fn offers(&self, vendor: &str) -> Vec<LocalModel> {
        self.provider(vendor)
            .map_or_else(Vec::new, |provider| self.served.offers(provider))
    }

    /// The model a check asks of `vendor`: the one typed, the one that
    /// answered before, or one it is known to have.
    fn check_model(&self, vendor: &'static str, cx: &gpui::App) -> Option<String> {
        let typed = self.model.read(cx).text().trim();
        if !typed.is_empty() {
            return Some(format!("{vendor}/{typed}"));
        }
        let before = self
            .provider(vendor)
            .filter(|_| lists(vendor) != Lists::Catalog)
            .and_then(|provider| provider.checked.as_ref())
            .map(|check| check.model.to_string());
        before.or_else(|| ai::check_model_for(vendor, self.pulled(vendor)))
    }

    /// The key and address to ask `vendor` with, or what is missing.
    fn typed(&self, vendor: &'static str, cx: &gpui::App) -> Result<Typed, Trouble> {
        let typed = self.key.read(cx).text().trim();
        let kept = self
            .provider(vendor)
            .filter(|_| !self.lacks_key(vendor))
            // Replacing a key means typing one; a server's may stay as it is.
            .filter(|_| self.changing != Some(Changing::Key) || needs_address(vendor));
        let key = if !typed.is_empty() {
            // Owned: it moves to the IO thread and into rig.
            Key::Typed(typed.into())
        } else if let Some(provider) = kept {
            Key::from_kept(provider.key_from)
        } else if ai::key_in_environment(vendor).is_some() {
            Key::Environment
        } else if known(vendor).is_some_and(ProviderInfo::needs_key) {
            return Err(Trouble::new(
                "No key",
                sequelizer_ai::key_page(vendor).map_or_else(
                    || "Paste the provider's API key.".to_owned(),
                    |page| format!("Paste a key from {page}."),
                ),
            ));
        } else {
            Key::None
        };
        if sequelizer_ai::in_account(vendor) {
            let address = self.typed_account(vendor, cx)?;
            return Ok(Typed {
                key,
                address: Some(address),
            });
        }
        let address = address_of(vendor, self.address.read(cx).text());
        if address.is_empty() && needs_address(vendor) {
            return Err(Trouble::new(
                "No address",
                "Type where it answers, for example https://llm.example.com.",
            ));
        }
        Ok(Typed {
            key,
            address: (!address.is_empty()).then(|| address.into()),
        })
    }

    pub(super) fn failed(&mut self, trouble: Trouble, cx: &mut Context<Self>) {
        self.checking = Checking::Failed(trouble);
        cx.notify();
    }

    /// Asks `vendor` as typed: a server being added is first asked which
    /// models it has, unless one was named.
    pub(super) fn check(&mut self, vendor: &'static str, cx: &mut Context<Self>) {
        let adding = matches!(self.page, Page::Add(_));
        let named = !self.model.read(cx).text().trim().is_empty();
        if adding && !named && lists(vendor) == Lists::Server {
            self.list(vendor, cx);
            return;
        }
        if adding && !named && sequelizer_ai::in_account(vendor) {
            self.list_account(vendor, cx);
            return;
        }
        if let Some(model) = self.check_model(vendor, cx) {
            self.check_with(vendor, model, named, cx);
            return;
        }
        let fix = match lists(vendor) {
            Lists::Server => "Give it a model first, then look again.",
            Lists::Typed => "Type the name you gave the deployment.",
            Lists::Catalog | Lists::Account => {
                "The catalog lists no current model for this provider."
            }
        };
        self.failed(Trouble::new("No model to ask", fix), cx);
    }

    /// Asks the server which models it has: one is asked straight away,
    /// several are shown to pick from.
    fn list(&mut self, vendor: &'static str, cx: &mut Context<Self>) {
        let typed = match self.typed(vendor, cx) {
            Ok(typed) => typed,
            Err(trouble) => return self.failed(trouble, cx),
        };
        let asking = ai::served(cx.global::<Io>(), vendor, typed.key, typed.address);
        let task = cx.spawn(async move |settings, cx| {
            let listed = asking.await;
            settings
                .update(cx, |settings, cx| match listed {
                    Ok(models) => match models.as_slice() {
                        [] => settings.failed(
                            Trouble::new(
                                "It answered, but listed no model",
                                if needs_address(vendor) {
                                    "Type a model's name below, as the server has it."
                                } else {
                                    "Give it one first, then look again."
                                },
                            ),
                            cx,
                        ),
                        [only] => {
                            let model = format!("{vendor}/{}", only.id);
                            settings.check_with(vendor, model, true, cx);
                        }
                        _ => {
                            settings.checking = Checking::Pick(models);
                            settings
                                .filter
                                .update(cx, |field, cx| field.set_text("", cx));
                            cx.notify();
                        }
                    },
                    Err(trouble) => settings.failed(trouble, cx),
                })
                .ok();
        });
        self.checking = Checking::Running { _task: task };
        cx.notify();
    }

    /// Checks `vendor` with `model` and, if it passes, keeps the provider,
    /// its key, and the model where nobody answers yet; with `answers`, the
    /// person picked it to answer.
    fn check_with(
        &mut self,
        vendor: &'static str,
        model: String,
        answers: bool,
        cx: &mut Context<Self>,
    ) {
        let Typed { key, address } = match self.typed(vendor, cx) {
            Ok(typed) => typed,
            Err(trouble) => return self.failed(trouble, cx),
        };
        let kept = key.kept();
        // Kept with the provider once the check passes.
        let keep_address = address.clone();
        let io = cx.global::<Io>();
        // The key is kept only once the check passes.
        let checking = ai::check_keeping(io, vendor, &model, key, address, ai::keep_in_secrets);
        let task = cx.spawn(async move |settings, cx| {
            let checked = checking.await;
            settings
                .update(cx, |settings, cx| match checked {
                    Ok(checked) => {
                        let picked = (model.as_str(), answers);
                        Self::keep(vendor, kept, keep_address, picked, &checked, cx);
                    }
                    Err(trouble) => settings.failed(trouble, cx),
                })
                .ok();
        });
        self.checking = Checking::Running { _task: task };
        cx.notify();
    }

    /// Keeps a provider whose check passed, and shows it.
    fn keep(
        vendor: &'static str,
        kept: KeyFrom,
        address: Option<Box<str>>,
        picked: (&str, bool),
        checked: &Checked,
        cx: &Context<Self>,
    ) {
        let local = cx.global::<Local>();
        let keeping = ai::keep_provider(local, vendor, kept, address, picked, checked);
        cx.spawn(async move |settings, cx| {
            let kept = keeping.await;
            settings
                .update(cx, |settings, cx| {
                    match kept {
                        Ok(()) => {
                            settings.checking = Checking::Idle;
                            settings.changing = None;
                            settings.page = Page::Provider(vendor);
                            for field in [&settings.key, &settings.model] {
                                field.update(cx, |field, cx| field.set_text("", cx));
                            }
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

    // ---- Adding one ----

    /// Every provider, grouped; or the form for the one picked.
    pub(super) fn add(
        &self,
        picked: Option<&'static str>,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let page = div().flex().flex_col().gap(px(S4));
        if let Some(vendor) = picked {
            return page
                .child(Self::back(palette, Page::Add(None), cx))
                .child(title(
                    palette,
                    sequelizer_ai::display_name(vendor),
                    about(vendor),
                ))
                .child(self.form(vendor, palette, cx));
        }
        let filter = self.filter.read(cx).text().to_lowercase();
        let mut all: Vec<&'static str> = sequelizer_ai::providers()
            .map(ProviderInfo::vendor)
            .filter(|vendor| {
                filter.is_empty()
                    || vendor.contains(&filter)
                    || sequelizer_ai::display_name(vendor)
                        .to_lowercase()
                        .contains(&filter)
            })
            .collect();
        // By name, but the easiest to set up on this Mac before the others.
        all.sort_by_key(|vendor| {
            let nearby = self.nearby.iter().position(|(known, _)| known == vendor);
            let name = sequelizer_ai::display_name(vendor).to_lowercase();
            (nearby.unwrap_or(usize::MAX), name)
        });
        // What is running already comes first: it is one press away.
        let [first, second] = if self.any_to_use() {
            [Group::OnThisMac, Group::Popular]
        } else {
            [Group::Popular, Group::OnThisMac]
        };
        let groups = [first, second, Group::Gateway, Group::Cloud, Group::More]
            .into_iter()
            .filter_map(|group| {
                let tiles: Vec<_> = all
                    .iter()
                    .filter(|vendor| sequelizer_ai::group(vendor) == group)
                    .map(|vendor| self.vendor_tile(vendor, palette, cx))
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
        page.child(Self::back(palette, Page::General, cx))
            .child(title(
                palette,
                "Add a provider",
                "Pick one; you can add more later.",
            ))
            .child(
                card(palette)
                    .child(div().w(px(280.)).child(self.filter.clone()))
                    .children(groups)
                    .when(all.is_empty(), |d| {
                        d.child(note(
                            palette,
                            "None by that name. If it speaks OpenAI's API, add it as Another server.",
                        ))
                    }),
            )
    }

    /// One provider in the add page's grid, with how it stands here.
    fn vendor_tile(
        &self,
        vendor: &'static str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let set_up = self.provider(vendor).is_some();
        let tag = if set_up {
            Some(("Set up", palette.ok))
        } else if matches!(self.nearby(vendor), Some(Nearby::Running(_))) {
            Some(("Running", palette.ok))
        } else if ai::key_in_environment(vendor).is_some() {
            Some(("Found", palette.accent))
        } else {
            None
        };
        div()
            .id(SharedString::from(format!("vendor-{vendor}")))
            .debug_selector(move || format!("vendor-{vendor}"))
            .w(px(208.))
            .px(px(S3))
            .py(px(S2))
            .rounded(px(RADIUS))
            .border_1()
            .border_color(rgb(palette.border))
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
                let page = if set_up {
                    Page::Provider(vendor)
                } else {
                    Page::Add(Some(vendor))
                };
                settings.show(page, window, cx);
            }))
    }

    /// Where a server answers, its key and, where only the person knows
    /// it, the model's name.
    fn server_fields(&self, vendor: &'static str, palette: &Palette, cx: &Context<Self>) -> Div {
        let needs_key = known(vendor).is_some_and(ProviderInfo::needs_key);
        let typed = lists(vendor) == Lists::Typed;
        let open = is_open(&address_of(vendor, self.address.read(cx).text()));
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(labelled(
                palette,
                "Address",
                &self.address,
                if typed {
                    "Your resource's endpoint, like https://shop.openai.azure.com."
                } else {
                    "Where it answers. /v1 is added where you leave it out."
                },
            ))
            .when(open, |d| {
                d.child(div().small().text_color(rgb(palette.warning)).child(
                    "Not encrypted: others on the network could read what is sent, the key too. Use https if it has it.",
                ))
            })
            .child(labelled(
                palette,
                if needs_key { "API key" } else { "API key, if it asks for one" },
                &self.key,
                key_note(vendor),
            ))
            .child(labelled(
                palette,
                if typed { "Deployment" } else { "Model" },
                &self.model,
                if typed {
                    "The name you gave it in Azure."
                } else {
                    "Leave empty to pick from those it has."
                },
            ))
    }

    /// A hosted provider's key, with its address out of the way.
    fn hosted_fields(&self, vendor: &'static str, palette: &Palette, cx: &Context<Self>) -> Div {
        let needs_key = known(vendor).is_some_and(ProviderInfo::needs_key);
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .when_some(
                ai::key_in_environment(vendor).filter(|_| needs_key),
                |d, env| {
                    d.child(note(
                        palette,
                        format!(
                            concat!(
                                "Found {env} in this app's environment. Use it as is (read at launch, never stored), or paste a key to keep in ",
                                crate::secrets::store_name!(),
                                "."
                            ),
                            env = env
                        ),
                    ))
                },
            )
            .when(needs_key, |d| {
                d.child(labelled(palette, "API key", &self.key, key_note(vendor)))
            })
            .when(sequelizer_ai::group(vendor) == Group::OnThisMac, |d| {
                d.child(self.nearby_card(vendor, palette, cx))
            })
            .child(if self.changing == Some(Changing::Address) {
                labelled(
                    palette,
                    "Address",
                    &self.address,
                    if sequelizer_ai::group(vendor) == Group::OnThisMac {
                        "Where it answers, on this Mac or another. Empty is the usual one."
                    } else {
                        "For a company gateway or proxy that speaks the same API. Empty is the usual one."
                    },
                )
            } else {
                div().flex().child(
                    Button::new("add-elsewhere", "Use another address")
                        .kind(Kind::Quiet)
                        .small()
                        .render(palette)
                        .on_click(cx.listener(|settings, _, _, cx| {
                            settings.changing = Some(Changing::Address);
                            cx.notify();
                        })),
                )
            })
    }

    /// The key (or address) for `vendor`, and Check and add; or the models
    /// its server has, to pick from.
    fn form(&self, vendor: &'static str, palette: &Palette, cx: &Context<Self>) -> Div {
        if let Checking::Pick(models) = &self.checking {
            return self.offered(vendor, models, palette, cx);
        }
        let asks = self.model.read(cx).text().trim().is_empty();
        let on_this_mac = sequelizer_ai::group(vendor) == Group::OnThisMac;
        let model = self.check_model(vendor, cx);
        let listed = model.as_deref().and_then(catalog_model);
        let model_name = listed.map_or_else(
            || {
                let id = model.as_deref().and_then(|m| m.split_once('/'));
                match id {
                    Some((ai::LLAMACPP, _)) => "the model it loaded",
                    Some((_, id)) => id,
                    None => "a model",
                }
                .to_owned()
            },
            |m| m.display_name().to_owned(),
        );
        // The check's reply is at most 16 tokens; its prompt about 10.
        let cost = listed
            .and_then(ModelInfo::price_per_million)
            .map(|(input, output)| (10. * input + 16. * output) / 1e6);
        let does = if asks && sequelizer_ai::in_account(vendor) {
            "You pick a model next, and it gets one tiny request. Nothing is saved until that passes.".to_owned()
        } else if asks && lists(vendor) == Lists::Server {
            "It is asked which models it has, then the one you pick gets one tiny request. Nothing is saved until that passes.".to_owned()
        } else {
            format!(
                "Check sends one tiny request (“{}”) to {model_name}{}. Nothing is saved until it passes.",
                sequelizer_ai::CHECK_PROMPT,
                cost.map_or_else(String::new, |c| format!(", for {}", usd(c)))
            )
        };
        let label = if self.is_awaited(vendor, cx) {
            "Look again"
        } else if asks && sequelizer_ai::in_account(vendor) {
            "Pick a model"
        } else if asks && lists(vendor) == Lists::Server {
            // Found already, but the one picked wouldn't do.
            if self
                .failure()
                .is_some_and(|trouble| trouble.cause == Cause::Model)
            {
                "Pick another"
            } else {
                "Find its models"
            }
        } else {
            "Check and add"
        };
        card(palette)
            .child(if sequelizer_ai::in_account(vendor) {
                self.account_fields(vendor, palette)
            } else if needs_address(vendor) {
                self.server_fields(vendor, palette, cx)
            } else {
                self.hosted_fields(vendor, palette, cx)
            })
            .child(note(palette, does))
            .when(
                on_this_mac && matches!(self.checking, Checking::Running { .. }),
                |d| {
                    d.child(note(
                        palette,
                        "A model that isn't loaded yet can take a minute or two.",
                    ))
                },
            )
            .when_some(self.failure(), |d, trouble| {
                d.child(trouble_box(palette, trouble))
            })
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
                    .child(self.check_button("add-check", label, vendor, palette, cx)),
            )
    }

    /// The models a server has: the one pressed is checked and answers.
    fn offered(
        &self,
        vendor: &'static str,
        models: &[LocalModel],
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let find = self.filter.read(cx).text().trim().to_lowercase();
        let found: Vec<&LocalModel> = models
            .iter()
            .filter(|model| {
                model.id.to_lowercase().contains(&find)
                    || catalog_model(&format!("{vendor}/{}", model.id))
                        .is_some_and(|listed| listed.display_name().to_lowercase().contains(&find))
            })
            .collect();
        let more = found.len().saturating_sub(LISTED);
        let count = units::count(u64::try_from(models.len()).unwrap_or(0), "model", "models");
        card(palette)
            .child(heading(
                palette,
                "Which one should answer?",
                format!("It has {count}. You can change it any time."),
            ))
            .when(models.len() > LISTED, |d| {
                d.child(div().w(px(280.)).child(self.filter.clone()))
            })
            .child(
                div().flex().flex_col().children(
                    found
                        .into_iter()
                        .take(LISTED)
                        .enumerate()
                        .map(|(i, model)| Self::offered_row(i, vendor, model, palette, cx)),
                ),
            )
            .when(more > 0, |d| {
                d.child(note(palette, format!("{more} more: find one by name.")))
            })
            .child(note(
                palette,
                match vendor {
                    _ if sequelizer_ai::in_account(vendor) => "Your account may not have all of these: the one you pick gets one tiny request, which says so. Nothing is saved until that passes.",
                    "lmstudio" => "It gets one tiny request to check it. Load it in LM Studio with a context length of 16,000 or more, or it can't read what it is sent.",
                    _ => "It gets one tiny request to check it. Nothing is saved until that passes.",
                },
            ))
            .child(
                div().flex().justify_end().child(
                    Button::new("offered-back", "Back")
                        .render(palette)
                        .on_click(cx.listener(|settings, _, _, cx| {
                            settings.checking = Checking::Idle;
                            cx.notify();
                        })),
                ),
            )
    }

    fn offered_row(
        i: usize,
        vendor: &'static str,
        model: &LocalModel,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let reference = format!("{vendor}/{}", model.id);
        let listed = catalog_model(&reference);
        let pickable = model.calls_tools != Some(false);
        let said = match listed {
            _ if !pickable => "Can't call tools".to_owned(),
            Some(listed) => format!("{} per million tokens", price(listed)),
            None => String::new(),
        };
        div()
            .id(("offered", i))
            .debug_selector(move || format!("offered-{i}"))
            .h(px(LIST_ROW))
            .px(px(S2))
            .rounded(px(RADIUS))
            .flex()
            .items_center()
            .gap(px(S3))
            .when(pickable, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(rgb(palette.hover)))
                    .on_click(cx.listener(move |settings, _, _, cx| {
                        // Owned: it goes with the check.
                        settings.check_with(vendor, reference.clone(), true, cx);
                    }))
            })
            .when(!pickable, |d| d.opacity(0.55))
            .child(
                cell(0.).truncate().child(
                    listed
                        .filter(|_| sequelizer_ai::in_account(vendor))
                        .map_or_else(|| model.id.to_string(), |m| m.display_name().to_owned()),
                ),
            )
            .child(div().small().text_color(rgb(palette.muted)).child(said))
            .into_any_element()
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
            .debug_selector(move || id.to_owned())
            .on_click(cx.listener(move |settings, _, _, cx| {
                if !matches!(settings.checking, Checking::Running { .. }) {
                    settings.check(vendor, cx);
                }
            }))
    }

    /// One provider: where its key is, its last check, its address, its models.
    pub(super) fn provider_page(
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
            .child(title(
                palette,
                name,
                if sequelizer_ai::in_account(vendor) {
                    "Its account, its last check and the models it offers."
                } else {
                    "Its key, its last check and the models it offers."
                },
            ))
            .child(self.provider_details(provider, vendor, palette, cx))
            .child(self.models_card(saved, vendor, palette, cx))
            .child(note(
                palette,
                if needs_address(vendor) {
                    "Each request goes from this Mac to that address, and from there wherever the server sends it. What it may contain is set for each connection, in General.".to_owned()
                } else if local {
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
                    "✓ Passed {} · {} {} in {} ms{}",
                    ago(c.at),
                    catalog_model(&c.model)
                        .map_or_else(|| c.model.to_string(), |m| m.display_name().to_owned()),
                    // One that thinks may spend the check on it.
                    if c.reply.is_empty() {
                        "answered".to_owned()
                    } else {
                        format!("replied “{}”", c.reply)
                    },
                    c.elapsed.as_millis(),
                    c.cost_usd
                        .map_or_else(String::new, |cost| format!(" · {}", usd(cost)))
                )
            },
        );
        // The field is there already where the key is gone.
        let own = sequelizer_ai::in_account(vendor);
        let replaces =
            own || needs_address(vendor) || (provider.key_from != KeyFrom::None && !lacks);
        let key_buttons = Self::key_buttons(replaces, vendor, palette, cx);
        let check_again = Button::new(
            "check-again",
            if running {
                "Checking…"
            } else {
                "Check again"
            },
        )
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
                if own { "Account" } else { "API key" },
                div().flex_1().child(if own {
                    account_words(vendor, provider.address.as_deref().unwrap_or_default())
                } else {
                    key
                }),
                Some(key_buttons.into_any_element()),
            ))
            .when(self.wants_key(vendor), |d| {
                d.child(self.retyped(vendor, palette, cx))
            })
            // A check of a key that is gone says nothing of the next one.
            .when(!lacks, |d| {
                d.child(detail_row(
                    palette,
                    "Last check",
                    div().flex_1().text_color(rgb(palette.ok)).child(check),
                    (self.changing.is_none()).then(|| check_again.into_any_element()),
                ))
            })
            .when_some(self.failure(), |d, trouble| {
                d.child(trouble_box(palette, trouble))
            })
            .when(!own, |d| {
                d.child(detail_row(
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
            })
            .when(known(vendor).is_some_and(ProviderInfo::takes_key), |d| {
                d.child(detail_row(
                    palette,
                    "Environment",
                    note(palette, environment),
                    None,
                ))
            })
    }

    /// The key typed again, and with a server's its address and model.
    fn retyped(&self, vendor: &'static str, palette: &Palette, cx: &Context<Self>) -> Div {
        let save = self.check_button("key-check", "Check and save", vendor, palette, cx);
        let own = sequelizer_ai::in_account(vendor);
        if own || needs_address(vendor) {
            return div()
                .flex()
                .flex_col()
                .gap(px(S3))
                .child(if own {
                    self.account_fields(vendor, palette)
                } else {
                    self.server_fields(vendor, palette, cx)
                })
                .child(div().flex().justify_end().child(save));
        }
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
            .child(save)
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
                    Button::new(
                        "key-replace",
                        if needs_address(vendor) || sequelizer_ai::in_account(vendor) {
                            "Change"
                        } else {
                            "Replace"
                        },
                    )
                    .render(palette)
                    .on_click(cx.listener(move |settings, _, window, cx| {
                        settings.changing = Some(Changing::Key);
                        settings.checking = Checking::Idle;
                        let first = if sequelizer_ai::in_account(vendor) {
                            &settings.account
                        } else {
                            &settings.key
                        };
                        first.update(cx, |field, cx| field.focus_handle(cx).focus(window, cx));
                        cx.notify();
                    })),
                )
            })
            .child(
                Button::new("key-remove", "Remove")
                    .render(palette)
                    .on_click(cx.listener(move |_, _, window, cx| {
                        Self::remove(vendor, window, cx);
                    })),
            )
    }
}

/// The model that answered `provider`'s last check, where `listed` lacks
/// it: one the person named.
pub(super) fn one_not_listed(
    vendor: &'static str,
    provider: &AiProvider,
    listed: &[ModelRow],
) -> Option<ModelRow> {
    let checked = provider.checked.as_ref()?;
    let (_, id) = checked.model.split_once('/')?;
    let known = listed.iter().any(|row| *row.reference == *checked.model);
    (!known).then(|| ModelRow {
        reference: checked.model.to_string(),
        name: id.to_owned(),
        id: id.to_owned(),
        provider: sequelizer_ai::display_name(vendor),
        price: "—".into(),
        context: "—".into(),
        tools: None,
        month: None,
    })
}

/// What a provider is, under its name.
fn about(vendor: &str) -> &'static str {
    match (vendor, sequelizer_ai::group(vendor)) {
        (sequelizer_ai::BEDROCK, _) => {
            "The models your AWS account may use, signed in as the aws command is."
        }
        (sequelizer_ai::VERTEX, _) => {
            "Gemini and Claude in your Google Cloud project, signed in as gcloud is."
        }
        ("litellm", _) => "Your LiteLLM proxy, with whatever models it is set up for.",
        ("compatible", _) => "Any server that speaks OpenAI's API: vLLM, a company's own gateway.",
        ("openrouter", _) => "One key for the models of many providers.",
        (_, Group::OnThisMac) => "Runs on this Mac: no key, and nothing leaves it.",
        (_, Group::Cloud) => "The models your company runs in its own account.",
        _ => "With an API key of your own.",
    }
}

fn key_note(vendor: &str) -> String {
    format!(
        concat!(
            "{}Stored in ",
            crate::secrets::store_name!(),
            ", which only you can read."
        ),
        sequelizer_ai::key_page(vendor)
            .map_or_else(String::new, |page| format!("Get one at {page}. "))
    )
}
