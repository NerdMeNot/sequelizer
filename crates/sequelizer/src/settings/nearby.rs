//! The model servers on this Mac: whether each is running, looked for
//! while Settings is open, and what to do where one isn't.

use gpui::{AnyElement, ClipboardItem, Context, Div, Task, div, prelude::*, px, rgb};
use sequelizer_ai::{LocalModel, lists};

use super::{Checking, Page, Settings, note};
use crate::ai::{self, LLAMACPP};
use crate::io::Io;
use crate::theme::Palette;
use crate::theme::size::{S2, S3};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind};
use crate::units;

/// The servers looked for, and where each answers unless told otherwise.
const LOOKED_FOR: [(&str, &str); 2] = [
    ("ollama", "localhost:11434"),
    ("lmstudio", "localhost:1234"),
];

/// Fetches a model that can use tools and runs with 16 GB of memory.
const PULL: &str = "ollama pull qwen3.5:9b";
const LLAMA_SERVER: &str = "llama-server --jinja -c 16384 -m model.gguf";

/// One of them, as it was found.
pub(super) enum Nearby {
    Looking { _task: Task<()> },
    Running(Vec<LocalModel>),
    Absent,
}

/// Where `vendor`'s server answers unless told otherwise.
fn place(vendor: &str) -> &'static str {
    LOOKED_FOR
        .iter()
        .find(|(known, _)| *known == vendor)
        .map_or("localhost:8080", |(_, place)| place)
}

impl Settings {
    /// Looks for every one of them.
    pub(super) fn look_nearby(cx: &Context<Self>) -> Vec<(&'static str, Nearby)> {
        LOOKED_FOR
            .iter()
            .map(|(vendor, _)| {
                let vendor = *vendor;
                let looking = ai::local_models(cx.global::<Io>(), vendor);
                let task = cx.spawn(async move |settings, cx| {
                    let found = looking.await.map_or(Nearby::Absent, Nearby::Running);
                    settings
                        .update(cx, |settings, cx| settings.found_nearby(vendor, found, cx))
                        // The window closed meanwhile.
                        .ok();
                });
                (vendor, Nearby::Looking { _task: task })
            })
            .collect()
    }

    /// Keeps how `vendor` was found.
    pub(super) fn found_nearby(
        &mut self,
        vendor: &'static str,
        found: Nearby,
        cx: &mut Context<Self>,
    ) {
        if let Some((_, nearby)) = self.nearby.iter_mut().find(|(known, _)| *known == vendor) {
            *nearby = found;
        }
        if self.page == Page::Add(Some(vendor)) && matches!(self.checking, Checking::Idle) {
            self.offer_nearby(vendor);
        }
        cx.notify();
    }

    pub(super) fn nearby(&self, vendor: &str) -> Option<&Nearby> {
        self.nearby
            .iter()
            .find(|(known, _)| *known == vendor)
            .map(|(_, nearby)| nearby)
    }

    /// The models of `vendor`, where it was found running with some.
    pub(super) fn running(&self, vendor: &str) -> &[LocalModel] {
        match self.nearby(vendor) {
            Some(Nearby::Running(models)) => models,
            _ => &[],
        }
    }

    /// Shows the models of `vendor` to pick from at once, where it was
    /// found running: there is nothing to type.
    pub(super) fn offer_nearby(&mut self, vendor: &'static str) {
        let models = self.running(vendor);
        if !models.is_empty() {
            // The list's own copy: a look again may replace the other.
            self.checking = Checking::Pick(models.to_vec());
        }
    }

    /// Whether anything on this Mac is running and not set up yet.
    pub(super) fn any_to_use(&self) -> bool {
        self.nearby.iter().any(|(vendor, nearby)| {
            matches!(nearby, Nearby::Running(_)) && self.provider(vendor).is_none()
        })
    }

    /// How a server on this Mac stands, and what to do where it can't be
    /// asked yet.
    pub(super) fn nearby_card(
        &self,
        vendor: &'static str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let place = place(vendor);
        let said = match self.nearby(vendor) {
            _ if vendor == LLAMACPP => format!("Expected at {place}."),
            None | Some(Nearby::Looking { .. }) => "Looking for it…".to_owned(),
            Some(Nearby::Running(models)) if models.is_empty() => {
                format!("Running at {place}, with no model yet.")
            }
            Some(Nearby::Running(models)) => {
                let count = u64::try_from(models.len()).unwrap_or(0);
                let count = units::count(count, "model", "models");
                return div().child(note(palette, format!("Running at {place} with {count}.")));
            }
            Some(Nearby::Absent) => format!("Not running at {place}."),
        };
        let running = matches!(self.nearby(vendor), Some(Nearby::Running(_)));
        let steps = match vendor {
            "ollama" => vec![
                (!running).then(|| {
                    let get = Self::site("nearby-get", "ollama.com", "https://ollama.com/download");
                    step("Install Ollama and open it.", get(palette))
                }),
                Some(step(
                    "In Terminal, fetch a model that can use tools:",
                    self.command("nearby-pull", PULL, palette, cx),
                )),
            ],
            "lmstudio" => vec![
                (!running).then(|| {
                    let get =
                        Self::site("nearby-get", "lmstudio.ai", "https://lmstudio.ai/download");
                    step("Install LM Studio and open it.", get(palette))
                }),
                Some(step(
                    "Load a model that can use tools, with a context length of 16,000 or more.",
                    div().into_any_element(),
                )),
                Some(step(
                    "Start the server, in its Developer section.",
                    div().into_any_element(),
                )),
            ],
            _ => vec![Some(step(
                "Start it like this, with your own model:",
                self.command("nearby-start", LLAMA_SERVER, palette, cx),
            ))],
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S2))
            .debug_selector(|| "nearby-steps".to_owned())
            .child(div().medium().child(said))
            .children(steps.into_iter().flatten().enumerate().map(|(i, step)| {
                let number = div().tabular().text_color(rgb(palette.muted));
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(number.small().child(format!("{}.", i + 1)))
                    .child(step)
            }))
            .when(vendor == "ollama", |d| {
                d.child(note(palette, "A 6.6 GB download, for a Mac with 16 GB of memory. With 32 GB, qwen3.5:27b answers better."))
            })
    }

    /// A button that opens a server's own site.
    fn site(
        id: &'static str,
        name: &'static str,
        url: &'static str,
    ) -> impl FnOnce(&Palette) -> AnyElement {
        move |palette| {
            Button::new(id, name)
                .kind(Kind::Quiet)
                .small()
                .render(palette)
                .on_click(move |_, _, cx| cx.open_url(url))
                .into_any_element()
        }
    }

    /// A command to run in Terminal, with a button that copies it.
    fn command(
        &self,
        id: &'static str,
        command: &'static str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .items_center()
            .gap(px(S2))
            .child(div().mono().child(command))
            .child(
                Button::new(id, if self.copied { "Copied" } else { "Copy" })
                    .small()
                    .render(palette)
                    .debug_selector(move || id.to_owned())
                    .on_click(cx.listener(move |settings, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(command.to_owned()));
                        settings.copied = true;
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    /// Whether adding `vendor` now can only look for it again.
    pub(super) fn is_awaited(&self, vendor: &str, cx: &gpui::App) -> bool {
        lists(vendor) == sequelizer_ai::Lists::Server
            && self.nearby(vendor).is_some()
            && self.running(vendor).is_empty()
            && self.address.read(cx).text().trim().is_empty()
    }
}

fn step(says: &'static str, does: AnyElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(S3))
        .small()
        .child(says)
        .child(does)
}
