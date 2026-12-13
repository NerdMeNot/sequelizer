//! "Choose a model to start" (the Arriving boards' R7): the assistant
//! panel while no model answers questions. A key pasted for a hosted
//! provider, or the address of a model server on this Mac, checked with
//! one 1-token request before anything is kept; nothing is sent, or
//! looked for, until Check is pressed. Settings › AI does the rest.

use gpui::{
    Context, Div, Entity, EventEmitter, IntoElement, ParentElement, Render, SharedString, Styled,
    Subscription, Task, Window, div, prelude::*, px, rgb,
};
use sequelizer_ai::{Group, Trouble};

use crate::ai::{self, Key};
use crate::field::{FieldEvent, TextField};
use crate::io::Io;
use crate::local::Local;
use crate::settings::Page;
use crate::theme::size::{RADIUS_LARGE, S1, S2, S3};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind};
use crate::windows;

/// A model is set up: the panel reads its rules again.
pub(in crate::shell) struct Ready;

/// Which way the person picked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    Key,
    OnThisMac,
}

enum Checking {
    Idle,
    Running { _task: Task<()> },
    Failed(Trouble),
}

pub(in crate::shell) struct Setup {
    appearance: Appearance,
    way: Way,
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

/// Hosted providers offered here: the popular ones. Settings › AI has
/// every one rig knows.
fn hosted() -> impl Iterator<Item = &'static str> {
    sequelizer_ai::providers()
        .map(sequelizer_ai::ProviderInfo::vendor)
        .filter(|vendor| sequelizer_ai::group(vendor) == Group::Popular)
}

/// Model servers on this Mac.
fn on_this_mac() -> impl Iterator<Item = &'static str> {
    sequelizer_ai::providers()
        .map(sequelizer_ai::ProviderInfo::vendor)
        .filter(|vendor| sequelizer_ai::group(vendor) == Group::OnThisMac)
}

/// Where a server on this Mac usually listens, shown until one is typed.
fn usual_address(vendor: &str) -> &'static str {
    if vendor == ai::LLAMACPP {
        "http://localhost:8080"
    } else {
        "http://localhost:11434"
    }
}

impl Setup {
    pub(in crate::shell) fn new(appearance: Appearance, cx: &mut Context<Self>) -> Self {
        let vendor = hosted().next().unwrap_or("anthropic");
        // Ollama first, as most people on a Mac have it.
        let local = on_this_mac()
            .find(|vendor| *vendor == "ollama")
            .or_else(|| on_this_mac().next())
            .unwrap_or("ollama");
        let field = |placeholder: &'static str, secret: bool, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let field = TextField::new("", cx).with_placeholder(placeholder);
                let mut field = if secret { field.secret() } else { field.mono() };
                field.set_appearance(appearance, cx);
                field
            })
        };
        let key = field("Paste the provider's API key", true, cx);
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
            appearance,
            way: Way::Key,
            vendor,
            key,
            local,
            address,
            checking: Checking::Idle,
            _fields: events,
        }
    }

    pub(in crate::shell) fn set_appearance(
        &mut self,
        appearance: Appearance,
        cx: &mut Context<Self>,
    ) {
        self.appearance = appearance;
        for field in [&self.key, &self.address] {
            field.update(cx, |field, cx| field.set_appearance(appearance, cx));
        }
        cx.notify();
    }

    /// `SEQUELIZER_DEV_SETUP=local|local!`: picks a model on this Mac,
    /// and with `!` presses Check. For development, never in normal use.
    pub(in crate::shell) fn dev_press(&mut self, cx: &mut Context<Self>) {
        let Ok(given) = std::env::var("SEQUELIZER_DEV_SETUP") else {
            return;
        };
        if given.starts_with("local") {
            self.pick_way(Way::OnThisMac, cx);
        }
        if given.ends_with('!') {
            self.check(cx);
        }
    }

    fn pick_way(&mut self, way: Way, cx: &mut Context<Self>) {
        self.way = way;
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
        let task = match self.way {
            Way::Key => self.check_key(cx),
            Way::OnThisMac => Some(self.check_local(cx)),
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

    fn way_card(
        &self,
        way: Way,
        title: &'static str,
        body: Div,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let on = self.way == way;
        div()
            .id(title)
            .flex()
            .flex_col()
            .gap(px(S2))
            .p(px(S3))
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(if on { palette.accent } else { palette.border }))
            .bg(rgb(palette.work))
            .when(!on, |d| {
                d.cursor_pointer()
                    .on_click(cx.listener(move |setup, _, _, cx| setup.pick_way(way, cx)))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(radio(on, palette))
                    .child(div().semibold().child(title)),
            )
            .when(on, |d| d.child(div().pl(px(22.)).child(body)))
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

    /// What Check does, and Check.
    fn check_row(
        &self,
        id: &'static str,
        said: &'static str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let running = matches!(self.checking, Checking::Running { .. });
        div()
            .flex()
            .items_center()
            .gap(px(S2))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child(said),
            )
            .child(
                Button::new(id, if running { "Checking…" } else { "Check" })
                    .kind(Kind::Primary)
                    .small()
                    .disabled(running)
                    .render(palette)
                    .on_click(cx.listener(|setup, _, _, cx| setup.check(cx))),
            )
    }

    fn outcome(&self, palette: &Palette) -> Option<Div> {
        match &self.checking {
            Checking::Idle => None,
            Checking::Running { .. } => Some(
                div()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child("Checking…"),
            ),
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
        let palette = self.appearance.palette();
        let key = div()
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(Self::vendor_pills(
                hosted(),
                self.vendor,
                palette,
                cx,
                |setup, vendor, _| setup.vendor = vendor,
            ))
            // Entity handles are cheap references.
            .child(self.key.clone())
            .child(self.check_row(
                "setup-check-key",
                "Kept by Sequelizer · one 1-token request to check",
                palette,
                cx,
            ));
        let local = div()
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(Self::vendor_pills(
                on_this_mac(),
                self.local,
                palette,
                cx,
                Self::pick_local,
            ))
            // Entity handles are cheap references.
            .child(self.address.clone())
            .child(self.check_row(
                "setup-check-local",
                "Type its address if it isn't the usual one; nothing is looked for until Check.",
                palette,
                cx,
            ));
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(div().headline().child("Choose a model to start"))
                    .child(
                        div()
                            .small()
                            .text_color(rgb(palette.muted))
                            .child("Nothing is sent until you press Check."),
                    ),
            )
            .child(self.way_card(Way::Key, "Paste an API key", key, palette, cx))
            .child(self.way_card(
                Way::OnThisMac,
                "Use a model on this Mac",
                local,
                palette,
                cx,
            ))
            .children(self.outcome(palette))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S1))
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child(div().flex_1().min_w_0().child(
                        "Settings › AI changes it later, and sets a model per job and a monthly limit.",
                    ))
                    .child(
                        Button::new("setup-settings", "Open")
                            .kind(Kind::Quiet)
                            .small()
                            .render(palette)
                            .on_click(|_, _, cx| {
                                cx.defer(|cx| windows::show_settings(Page::Overview, cx));
                            }),
                    ),
            )
    }
}

fn radio(on: bool, palette: &Palette) -> Div {
    div()
        .size(px(14.))
        .flex_none()
        .rounded(px(7.))
        .border_1()
        .border_color(rgb(if on { palette.accent } else { palette.strong }))
        .flex()
        .items_center()
        .justify_center()
        .when(on, |d| {
            d.child(div().size(px(6.)).rounded(px(3.)).bg(rgb(palette.accent)))
        })
}
