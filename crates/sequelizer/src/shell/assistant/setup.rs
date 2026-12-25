//! Who answers (the board "Talk to your database"): shown while no model answers
//! questions, and in "Who answers" to add a provider or change one. A key
//! pasted for a hosted provider, or the address of a model server on this
//! Mac, checked with one 1-token request before anything is kept; nothing
//! is sent, or looked for, until Check is pressed.

use gpui::{
    Context, Div, Entity, EventEmitter, IntoElement, ParentElement, Render, SharedString, Styled,
    Subscription, Task, Window, div, prelude::*, px, rgb,
};
use sequelizer_ai::{Group, Trouble};

use crate::ai::{self, Key};
use crate::field::{FieldEvent, TextField};
use crate::io::Io;
use crate::local::Local;
use crate::theme::size::{RADIUS_LARGE, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind};

/// A model is set up: the panel reads its rules again.
pub(in crate::shell) struct Ready;

/// Who the person picked: one of the two best known, a server on this
/// Mac, or one of the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Who {
    Known(&'static str),
    OnThisMac,
    Others,
}

/// Why someone is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::shell) enum Need {
    /// Nobody was chosen.
    Nobody,
    /// This provider was, but its key isn't here.
    Lost(&'static str),
    /// This provider didn't take its key.
    Refused(&'static str),
}

/// What it is shown for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Aim {
    /// Nobody answers yet.
    Start,
    /// Something asked of the AI on the page it is shown on waits for it.
    Here,
    /// One more provider, in "Who answers".
    Add,
    /// One provider set up already: the others aren't offered.
    Change,
}

const WHO: [Who; 4] = [
    Who::Known("anthropic"),
    Who::Known("openai"),
    Who::OnThisMac,
    Who::Others,
];

enum Checking {
    Idle,
    Running { _task: Task<()> },
    Failed(Trouble),
}

pub(in crate::shell) struct Setup {
    who: Who,
    aim: Aim,
    need: Need,
    /// The hosted provider the key is for.
    vendor: &'static str,
    key: Entity<TextField>,
    /// The server on this Mac, and its address.
    local: &'static str,
    address: Entity<TextField>,
    checking: Checking,
    _fields: [Subscription; 2],
}

impl EventEmitter<Ready> for Setup {}

/// Every other hosted provider that takes a key.
fn others() -> impl Iterator<Item = &'static str> {
    sequelizer_ai::providers()
        .filter(|provider| provider.needs_key())
        .map(sequelizer_ai::ProviderInfo::vendor)
        .filter(|vendor| {
            matches!(sequelizer_ai::group(vendor), Group::Popular | Group::More)
                && !WHO.contains(&Who::Known(vendor))
                && ai::check_model_for(vendor, &[]).is_some()
        })
}

/// Model servers on this Mac.
fn on_this_mac() -> impl Iterator<Item = &'static str> {
    sequelizer_ai::providers()
        .map(sequelizer_ai::ProviderInfo::vendor)
        .filter(|vendor| sequelizer_ai::group(vendor) == Group::OnThisMac)
}

/// Where a server on this Mac usually listens, shown until one is typed.
pub(super) fn usual_address(vendor: &str) -> &'static str {
    if vendor == ai::LLAMACPP {
        "http://localhost:8080"
    } else {
        "http://localhost:11434"
    }
}

impl Setup {
    pub(in crate::shell) fn new(cx: &mut Context<Self>) -> Self {
        // Ollama first, as most people on a Mac have it.
        let local = on_this_mac()
            .find(|vendor| *vendor == "ollama")
            .or_else(|| on_this_mac().next())
            .unwrap_or("ollama");
        let field = |placeholder: &'static str, secret: bool, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let field = TextField::new("", cx).with_placeholder(placeholder);

                if secret { field.secret() } else { field.mono() }
            })
        };
        let key = field("Paste a key", true, cx);
        let address = field(usual_address(local), false, cx);
        let events = [&key, &address].map(|field| {
            cx.subscribe(field, |setup, _, event: &FieldEvent, cx| match event {
                FieldEvent::Submit => setup.check(cx),
                FieldEvent::Changed => {
                    if matches!(setup.checking, Checking::Failed(_)) {
                        setup.checking = Checking::Idle;
                    }
                    cx.notify();
                }
            })
        });
        Self {
            who: Who::Known("anthropic"),
            aim: Aim::Start,
            need: Need::Nobody,
            vendor: "anthropic",
            key,
            local,
            address,
            checking: Checking::Idle,
            _fields: events,
        }
    }

    /// The same, for `need`: the provider whose key is asked for is
    /// picked, and the others are still offered.
    pub(in crate::shell) fn asking(self, need: Need) -> Self {
        let who = match need {
            Need::Nobody => return self,
            Need::Lost(vendor) | Need::Refused(vendor) => vendor,
        };
        let known = Who::Known(who);
        Self {
            who: if WHO.contains(&known) {
                known
            } else {
                Who::Others
            },
            vendor: who,
            need,
            ..self
        }
    }

    /// The same on the page of what waits for it, which goes on once
    /// someone answers.
    pub(in crate::shell) fn here(need: Need, cx: &mut Context<Self>) -> Self {
        Self {
            aim: Aim::Here,
            ..Self::new(cx).asking(need)
        }
    }

    /// The same for one more provider.
    pub(in crate::shell) fn another(cx: &mut Context<Self>) -> Self {
        Self {
            aim: Aim::Add,
            ..Self::new(cx)
        }
    }

    /// The same for one provider set up already: its key pasted again, or
    /// its server's `address` typed again.
    pub(in crate::shell) fn change(
        vendor: &'static str,
        address: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut setup = Self::new(cx);
        setup.aim = Aim::Change;
        if sequelizer_ai::group(vendor) == Group::OnThisMac {
            setup.who = Who::OnThisMac;
            setup.pick_local(vendor, cx);
            if let Some(address) = address {
                setup
                    .address
                    .update(cx, |field, cx| field.set_text(address, cx));
            }
        } else {
            setup.who = Who::Known(vendor);
            setup.vendor = vendor;
        }
        setup
    }

    /// The field to type in first.
    pub(in crate::shell) const fn field(&self) -> &Entity<TextField> {
        match self.who {
            Who::OnThisMac => &self.address,
            Who::Known(_) | Who::Others => &self.key,
        }
    }

    /// `SEQUELIZER_DEV_SETUP=local|local!`: picks a model on this Mac,
    /// and with `!` presses Check. For development, never in normal use.
    pub(in crate::shell) fn dev_press(&mut self, cx: &mut Context<Self>) {
        let Ok(given) = std::env::var("SEQUELIZER_DEV_SETUP") else {
            return;
        };
        if given.starts_with("local") {
            self.pick(Who::OnThisMac, cx);
        }
        if given.ends_with('!') {
            self.check(cx);
        }
    }

    fn pick(&mut self, who: Who, cx: &mut Context<Self>) {
        self.who = who;
        match who {
            Who::Known(vendor) => self.vendor = vendor,
            Who::Others => self.vendor = others().next().unwrap_or(self.vendor),
            Who::OnThisMac => {}
        }
        self.checking = Checking::Idle;
        cx.notify();
    }

    fn pick_local(&mut self, vendor: &'static str, cx: &mut Context<Self>) {
        self.local = vendor;
        self.address.update(cx, |field, cx| {
            field.set_placeholder(usual_address(vendor));
            cx.notify();
        });
        cx.notify();
    }

    /// Check: one 1-token request; only if it passes are the key and the
    /// provider kept, and the panel told.
    fn check(&mut self, cx: &mut Context<Self>) {
        if matches!(self.checking, Checking::Running { .. }) {
            return;
        }
        let task = match self.who {
            Who::Known(_) | Who::Others => self.check_key(cx),
            Who::OnThisMac => Some(self.check_local(cx)),
        };
        if let Some(task) = task {
            self.checking = Checking::Running { _task: task };
        }
        cx.notify();
    }

    fn check_key(&mut self, cx: &mut Context<Self>) -> Option<Task<()>> {
        let vendor = self.vendor;
        let typed = self.key.read(cx).text().trim();
        if typed.is_empty() {
            self.checking = Checking::Failed(Trouble::new(
                "No key",
                sequelizer_ai::key_page(vendor).map_or_else(
                    || "Paste the provider's API key.".to_owned(),
                    |page| format!("Paste a key from {page}."),
                ),
            ));
            return None;
        }
        let Some(model) = ai::check_model_for(vendor, &[]) else {
            self.checking = Checking::Failed(Trouble::new(
                "No model to ask",
                "The catalog lists no current model for this provider.",
            ));
            return None;
        };
        // Owned: it moves to the IO thread and into rig; the field is cleared.
        let key = Key::Typed(typed.into());
        let kept = key.kept();
        let checking = ai::check_keeping(
            cx.global::<Io>(),
            vendor,
            &model,
            key,
            None,
            ai::keep_in_secrets,
        );
        self.key.update(cx, |field, cx| field.set_text("", cx));
        Some(cx.spawn(async move |setup, cx| {
            let checked = checking.await;
            let kept = match checked {
                Ok(checked) => {
                    let keeping = cx.update(|cx| {
                        ai::keep_provider(
                            cx.global::<Local>(),
                            vendor,
                            kept,
                            None,
                            &model,
                            &checked,
                        )
                    });
                    keeping.await
                }
                Err(trouble) => Err(trouble),
            };
            setup.update(cx, |setup, cx| setup.done(kept, cx)).ok();
        }))
    }

    /// A server on this Mac: asked at the address typed (or its usual
    /// one) which models it has, then checked with one of them.
    fn check_local(&self, cx: &Context<Self>) -> Task<()> {
        let vendor = self.local;
        let address: Option<Box<str>> = Some(self.address.read(cx).text().trim())
            .filter(|a| !a.is_empty())
            .map(Box::from);
        let listing =
            (vendor != ai::LLAMACPP).then(|| ai::local_models(cx.global::<Io>(), address.clone()));
        cx.spawn(async move |setup, cx| {
            let pulled = match listing {
                Some(listing) => match listing.await {
                    Ok(pulled) => pulled,
                    Err(trouble) => {
                        setup
                            .update(cx, |setup, cx| setup.done(Err(trouble), cx))
                            .ok();
                        return;
                    }
                },
                None => Vec::new(),
            };
            let Some(model) = ai::check_model_for(vendor, &pulled) else {
                let trouble = Trouble::new(
                    "No model to ask",
                    "Pull one first, for example: ollama pull qwen3:8b",
                );
                setup
                    .update(cx, |setup, cx| setup.done(Err(trouble), cx))
                    .ok();
                return;
            };
            // The check's copy; the provider keeps the other.
            let kept_address = address.clone();
            let checking = cx.update(|cx| {
                ai::check_keeping(
                    cx.global::<Io>(),
                    vendor,
                    &model,
                    Key::None,
                    address,
                    ai::keep_in_secrets,
                )
            });
            let kept = match checking.await {
                Ok(checked) => {
                    let keeping = cx.update(|cx| {
                        ai::keep_provider(
                            cx.global::<Local>(),
                            vendor,
                            Key::None.kept(),
                            kept_address,
                            &model,
                            &checked,
                        )
                    });
                    keeping.await
                }
                Err(trouble) => Err(trouble),
            };
            setup.update(cx, |setup, cx| setup.done(kept, cx)).ok();
        })
    }

    fn done(&mut self, kept: Result<(), Trouble>, cx: &mut Context<Self>) {
        match kept {
            Ok(()) => {
                self.checking = Checking::Idle;
                cx.emit(Ready);
            }
            Err(trouble) => self.checking = Checking::Failed(trouble),
        }
        cx.notify();
    }

    // ---- Drawing ----

    /// Who may be picked, side by side, on as many lines as they need.
    fn choices(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_wrap()
            .gap(px(S2))
            .children(WHO.into_iter().enumerate().map(|(at, who)| {
                let on = self.who == who;
                let (name, needs) = match who {
                    Who::Known(vendor) => {
                        (sequelizer_ai::display_name(vendor), "With your API key")
                    }
                    Who::OnThisMac => ("On this Mac", "Ollama or llama.cpp"),
                    Who::Others => ("Others…", "Every provider"),
                };
                let hover = palette.hover;
                div()
                    .id(("setup-who", at))
                    .debug_selector(move || format!("setup-who-{at}"))
                    .flex_1()
                    // Two lines of two in the dialog, one of four on the page.
                    .min_w(px(if self.aim == Aim::Add { 200. } else { 132. }))
                    .px(px(S3))
                    .py(px(S2))
                    .rounded(px(RADIUS_LARGE))
                    .border_1()
                    .border_color(rgb(if on { palette.accent } else { palette.border }))
                    .bg(rgb(if on { palette.chip } else { palette.work }))
                    .child(div().medium().child(name))
                    .child(div().caption().text_color(rgb(palette.muted)).child(needs))
                    .when(!on, |d| {
                        d.cursor_pointer()
                            .hover(move |s| s.bg(rgb(hover)))
                            .on_click(cx.listener(move |setup, _, _, cx| setup.pick(who, cx)))
                    })
            }))
    }

    /// Pills to pick one of `vendors`, `picked` marked.
    fn vendor_pills(
        vendors: impl Iterator<Item = &'static str>,
        picked: &'static str,
        palette: &Palette,
        cx: &Context<Self>,
        pick: fn(&mut Self, &'static str, &mut Context<Self>),
    ) -> Div {
        div()
            .flex()
            .flex_wrap()
            .gap(px(S1))
            .children(vendors.map(|vendor| {
                let on = vendor == picked;
                div()
                    .id(vendor)
                    .px(px(S2))
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(rgb(if on { palette.accent } else { palette.border }))
                    .when(on, |d| {
                        d.bg(rgb(palette.chip)).text_color(rgb(palette.accent))
                    })
                    .small()
                    .cursor_pointer()
                    .child(sequelizer_ai::display_name(vendor))
                    .on_click(cx.listener(move |setup, _, _, cx| {
                        pick(setup, vendor, cx);
                        cx.notify();
                    }))
            }))
    }

    /// What it is, and why it is asked.
    fn head(&self, palette: &Palette) -> Option<Div> {
        let name = sequelizer_ai::display_name(self.vendor_asked());
        let again = "Paste it here, or pick someone else. It stays on this Mac.";
        let (title, why) = match (self.aim, self.need) {
            (Aim::Add | Aim::Change, _) => return None,
            (Aim::Start, Need::Nobody) => (
                "Talk to your database".to_owned(),
                "Choose who answers. Your key stays on this Mac, and nothing is sent until you ask."
                    .to_owned(),
            ),
            (Aim::Here, Need::Nobody) => (
                "Who should do it?".to_owned(),
                "Choose who answers. Your key stays on this Mac.".to_owned(),
            ),
            (_, Need::Lost(_)) => (
                format!("Your {name} key is needed again"),
                format!("Sequelizer doesn't have it any more. {again}"),
            ),
            (_, Need::Refused(_)) => (
                format!("{name} didn't accept your key"),
                format!("It may have been replaced or turned off. {again}"),
            ),
        };
        let title = div().child(title);
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(if self.aim == Aim::Start { S2 } else { S1 }))
                .child(if self.aim == Aim::Start {
                    title.greeting()
                } else {
                    title.headline()
                })
                .child(div().body().text_color(rgb(palette.muted)).child(why)),
        )
    }

    /// Whose key is asked for, whoever is picked now.
    const fn vendor_asked(&self) -> &'static str {
        match self.need {
            Need::Lost(vendor) | Need::Refused(vendor) => vendor,
            Need::Nobody => self.vendor,
        }
    }

    /// Check, and what it does.
    fn check_row(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let running = matches!(self.checking, Checking::Running { .. });
        let label = match self.aim {
            _ if running => "Checking…",
            Aim::Start => "Check and start",
            Aim::Here => "Check and go on",
            Aim::Add => "Check and add",
            Aim::Change => "Check and keep",
        };
        let said = if self.who == Who::OnThisMac {
            "Nothing is looked for until you press it."
        } else {
            "Sends one tiny request to check the key."
        };
        div()
            .flex()
            .items_center()
            .gap(px(S3))
            .child(
                Button::new("setup-check", label)
                    .kind(Kind::Primary)
                    .disabled(running)
                    .render(palette)
                    .debug_selector(|| "setup-check".to_owned())
                    .on_click(cx.listener(|setup, _, _, cx| setup.check(cx))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(said),
            )
    }

    fn outcome(&self, palette: &Palette) -> Option<Div> {
        match &self.checking {
            Checking::Idle | Checking::Running { .. } => None,
            Checking::Failed(trouble) => Some(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .small()
                    .child(
                        div()
                            .text_color(rgb(palette.danger))
                            .child(SharedString::from(trouble.said.to_string())),
                    )
                    .child(
                        div()
                            .text_color(rgb(palette.muted))
                            .child(SharedString::from(trouble.fix.to_string())),
                    ),
            ),
        }
    }
}

impl Render for Setup {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        // Entity handles are cheap references.
        let (label, field, pills) = match self.who {
            Who::OnThisMac => (
                "Its address, if not the usual one".to_owned(),
                self.address.clone(),
                (self.aim != Aim::Change).then(|| {
                    Self::vendor_pills(on_this_mac(), self.local, palette, cx, Self::pick_local)
                }),
            ),
            who => (
                format!("{} API key", sequelizer_ai::display_name(self.vendor)),
                self.key.clone(),
                (who == Who::Others).then(|| {
                    Self::vendor_pills(others(), self.vendor, palette, cx, |setup, vendor, _| {
                        setup.vendor = vendor;
                    })
                }),
            ),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .children(self.head(palette))
            .when(self.aim != Aim::Change, |d| {
                d.child(self.choices(palette, cx))
            })
            .children(pills)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(div().small().medium().child(label))
                    .child(field),
            )
            .children(self.outcome(palette))
            .child(self.check_row(palette, cx))
            .when(self.aim == Aim::Start, |d| {
                d.child(
                    div()
                        .pt(px(S4))
                        .border_t_1()
                        .border_color(rgb(palette.line))
                        .flex()
                        .flex_wrap()
                        .gap(px(S1))
                        .body()
                        .text_color(rgb(palette.muted))
                        .child("Everything else works without this.")
                        .child(
                            div()
                                .id("setup-no-ai")
                                .debug_selector(|| "setup-no-ai".to_owned())
                                .text_color(rgb(palette.accent))
                                .underline()
                                .cursor_pointer()
                                .child("I don\u{2019}t want AI in Sequelizer")
                                .on_click(|_, _, cx| {
                                    crate::windows::show_settings(
                                        crate::settings::Page::General,
                                        cx,
                                    );
                                }),
                        ),
                )
            })
    }
}
