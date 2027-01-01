//! Converse's own settings, where they are used (the boards for
//! Converse's model and keys): over the question box, which
//! model answers, who starts the queries it writes, whether rows are sent,
//! and the month's spend; and "Who answers", the providers, their keys and
//! the month's limit. Letting it go further on a protected environment
//! waits for the database's name; going back never asks. Every change to a
//! connection is in the audit log with the person's login.

use std::time::SystemTime;

use gpui::{
    AnyElement, Context, Div, Entity, EventEmitter, FocusHandle, Focusable as _, IntoElement,
    ParentElement, Render, SharedString, Styled, Subscription, Task, Window, div, prelude::*, px,
    rgb,
};
use sequelizer_ai::{ANSWERS, Group, Lists, lists};
use sequelizer_engine::{AiAccess, AiPrivacy, Personal, Protection, Running, SAMPLE_ROWS, Surface};
use sequelizer_store::{Actor, AiProvider, Audit, ConnectionAi, Scope, Tier};

use super::Place;
use crate::ai;
use crate::assets::Icon;
use crate::field::{FieldEvent, TextField};
use crate::io::Io;
use crate::local::Local;
use crate::settings::{month, price, usd};
use crate::theme::size::{S1, S2, S3};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, icon_button, menu_panel, menu_row, menu_rule, pick_row, segmented};

const PANEL: f32 = 440.;
/// The menu of which of two models answers.
const TIER: f32 = 320.;
/// The tallest the list of models grows before it scrolls.
const MODELS: f32 = 280.;

pub enum ControlsEvent {
    /// Something here changed: the assistant reads its rules again.
    Changed,
    /// A saved connection's access, as it is kept now.
    Access(AiAccess),
    /// Put away: typing goes back to the question box.
    Closed,
    /// Which model answers was picked, for what is asked next.
    Picked,
}

/// A change to what the AI may do or be sent on this connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    Running(Running),
    Sends(AiPrivacy),
}

/// What is shown.
enum Shown {
    Nothing,
    /// The panel over the question box.
    Panel,
    /// Which of two models answers, or both in turn. The stronger already
    /// answers the rest of this conversation, if it does.
    Tier {
        stronger: bool,
    },
    /// The models to pick from, in its place.
    Models,
    /// Turning AI off for this connection, waiting to be meant.
    Off,
    /// A step further on a protected environment, waiting for the
    /// database's name.
    Raise(Change),
}

/// This connection's settings and everyone's, as the store has them.
struct Kept {
    access: AiAccess,
    ai: ConnectionAi,
    /// The model that answers, `vendor/model`.
    model: Option<Box<str>>,
    /// The cheaper one beside it, where that is on.
    tiered: Option<ai::Tiered>,
    providers: Vec<AiProvider>,
    limit: Option<f64>,
    spent: f64,
}

impl Kept {
    const fn running(&self) -> Running {
        Running::of(self.access, self.ai.unasked)
    }
}

/// One model that may be picked.
struct Choice {
    vendor: &'static str,
    reference: String,
    name: String,
    price: String,
}

pub struct Controls {
    shown: Shown,
    /// Holds the keyboard while no field here does, so esc closes it.
    focus: FocusHandle,
    /// The connection it is about.
    place: Option<Place>,
    kept: Option<Kept>,
    /// The models a server on this Mac has, once asked: only while they
    /// are listed.
    pulled: ai::Served,
    typed: Entity<TextField>,
    find: Entity<TextField>,
    /// Why something couldn't be kept.
    error: Option<SharedString>,
    reading: Option<Task<()>>,
    looking: Vec<Task<()>>,
    _fields: [Subscription; 2],
}

impl EventEmitter<ControlsEvent> for Controls {}

impl Controls {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let field = |placeholder: &'static str, cx: &mut Context<Self>| {
            cx.new(|cx| TextField::new("", cx).with_placeholder(placeholder))
        };
        let typed = field("", cx);
        let find = field("Find a model", cx);
        let events = [
            cx.subscribe(&typed, |view, _, event: &FieldEvent, cx| match event {
                FieldEvent::Submit => view.allow(cx),
                FieldEvent::Changed => cx.notify(),
            }),
            cx.subscribe(&find, |view, _, event: &FieldEvent, cx| match event {
                // ↵ picks the first one listed.
                FieldEvent::Submit => {
                    if let Some(first) = view.choices(cx).into_iter().next() {
                        view.choose(first.reference, cx);
                    }
                }
                FieldEvent::Changed => cx.notify(),
            }),
        ];
        Self {
            shown: Shown::Nothing,
            focus: cx.focus_handle(),
            place: None,
            kept: None,
            pulled: ai::Served::default(),
            typed,
            find,
            error: None,
            reading: None,
            looking: Vec::new(),
            _fields: events,
        }
    }

    /// Opens the panel for `place`, or puts it away.
    pub fn toggle(&mut self, place: Option<&Place>, cx: &mut Context<Self>) {
        if matches!(self.shown, Shown::Nothing) {
            self.open(place, cx);
            self.shown = Shown::Panel;
            cx.notify();
        } else {
            self.close(cx);
        }
    }

    /// Opens the menu of which of two models answers, or puts it away.
    pub fn tier(&mut self, place: Option<&Place>, stronger: bool, cx: &mut Context<Self>) {
        if matches!(self.shown, Shown::Nothing) {
            self.open(place, cx);
            self.shown = Shown::Tier { stronger };
            cx.notify();
        } else {
            self.close(cx);
        }
    }

    /// Opens the list of models for `place`.
    pub fn models(&mut self, place: Option<&Place>, window: &mut Window, cx: &mut Context<Self>) {
        self.open(place, cx);
        self.show_models(window, cx);
    }

    fn open(&mut self, place: Option<&Place>, cx: &Context<Self>) {
        // Its own copy: the window may change database meanwhile.
        self.place = place.cloned();
        self.kept = None;
        self.error = None;
        self.read(cx);
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if matches!(self.shown, Shown::Nothing) {
            return;
        }
        self.shown = Shown::Nothing;
        self.looking.clear();
        self.error = None;
        cx.emit(ControlsEvent::Closed);
        cx.notify();
    }

    /// Opens what `SEQUELIZER_DEV_CONTROLS` names, once it is read.
    pub fn dev_show(
        &mut self,
        what: &str,
        place: Option<&Place>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if what == "models" {
            self.models(place, window, cx);
            return;
        }
        if what == "tier" {
            self.tier(place, false, cx);
            return;
        }
        self.toggle(place, cx);
        let rows = what == "rows";
        if !rows && what != "reads" {
            return;
        }
        cx.spawn_in(window, async move |view, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(1))
                .await;
            view.update_in(cx, |view, window, cx| {
                let Some(privacy) = view.kept.as_ref().map(|kept| kept.ai.privacy) else {
                    return;
                };
                let change = if rows {
                    Change::Sends(AiPrivacy {
                        sample_rows: SAMPLE_ROWS,
                        ..privacy
                    })
                } else {
                    Change::Running(Running::Reads)
                };
                view.ask(change, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Who starts the queries here, for tests: as kept, and as asked for
    /// while the database's name is waited for.
    #[cfg(all(test, feature = "server-tests"))]
    pub fn running(&self) -> (Option<Running>, bool) {
        (
            self.kept.as_ref().map(Kept::running),
            matches!(self.shown, Shown::Raise(_)),
        )
    }

    /// Whether anything is shown.
    pub const fn is_open(&self) -> bool {
        !matches!(self.shown, Shown::Nothing)
    }

    /// Reads everything shown from the store.
    fn read(&mut self, cx: &Context<Self>) {
        let protection = self
            .place
            .as_ref()
            .map_or(Protection::Protected, Place::protection);
        let saved = self
            .place
            .as_ref()
            .and_then(|place| place.saved.as_ref())
            .map(|saved| saved.id);
        let reading = cx.global::<Local>().ask(move |store| {
            let (since, ..) = month(SystemTime::now());
            let access = saved.and_then(|id| {
                let all = store.connections().ok()?;
                Some(all.iter().find(|c| c.id == id)?.ai_access)
            });
            let model = store.ai_job_model(ANSWERS).ok().flatten();
            Kept {
                access: access.unwrap_or_else(|| AiAccess::default_for(protection)),
                ai: saved
                    .and_then(|id| store.connection_ai(id, protection).ok())
                    .unwrap_or_else(|| ConnectionAi::default_for(protection)),
                tiered: model.as_deref().and_then(|model| ai::tiered(store, model)),
                model,
                providers: store.ai_providers().unwrap_or_default(),
                limit: store.ai_limit_usd().ok().flatten(),
                spent: store
                    .ai_spend_since(since)
                    .map_or(0., |spend| spend.total_usd()),
            }
        });
        self.reading = Some(cx.spawn(async move |view, cx| {
            let kept = reading.await;
            view.update(cx, |view, cx| {
                if let Some(kept) = &kept
                    && view.place.as_ref().is_some_and(|p| p.saved.is_some())
                {
                    cx.emit(ControlsEvent::Access(kept.access));
                }
                view.kept = kept;
                view.reading = None;
                if matches!(view.shown, Shown::Models) {
                    view.look(cx);
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Something was written: read again here, and by the assistant.
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.read(cx);
        cx.emit(ControlsEvent::Changed);
        cx.notify();
    }

    // ---- This connection ----

    /// Makes `change`, or asks for the database's name first.
    fn ask(&mut self, change: Change, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(kept), Some(place)) = (&self.kept, &self.place) else {
            return;
        };
        let protection = place.protection();
        let typed = match change {
            Change::Running(running) if running == kept.running() => return,
            Change::Sends(privacy) if privacy == kept.ai.privacy => return,
            Change::Running(running) => {
                running.needs_typed_confirmation(kept.running(), protection)
            }
            Change::Sends(privacy) => privacy.needs_typed_confirmation(kept.ai.privacy, protection),
        };
        if typed {
            self.shown = Shown::Raise(change);
            let name = SharedString::from(place.database.to_string());
            self.typed.update(cx, |field, cx| {
                field.set_placeholder(name);
                field.set_text("", cx);
            });
            self.typed.read(cx).focus_handle(cx).focus(window, cx);
        } else {
            self.make(change, cx);
        }
        cx.notify();
    }

    fn typed_right(&self, cx: &gpui::App) -> bool {
        self.place
            .as_ref()
            .is_some_and(|place| self.typed.read(cx).text() == &*place.database)
    }

    /// Makes the change waiting for the database's name, once it matches.
    fn allow(&mut self, cx: &Context<Self>) {
        if let Shown::Raise(change) = self.shown
            && self.typed_right(cx)
        {
            self.shown = Shown::Panel;
            self.make(change, cx);
        }
    }

    /// Keeps `change` with its audit entry.
    fn make(&self, change: Change, cx: &Context<Self>) {
        let (Some(kept), Some(place)) = (&self.kept, &self.place) else {
            return;
        };
        let Some(saved) = &place.saved else {
            return;
        };
        let (id, protection, access) = (saved.id, place.protection(), kept.access);
        let what = match change {
            Change::Running(to) => format!(
                "-- The AI's queries on {}: {} → {}",
                saved.title(),
                running_name(kept.running()),
                running_name(to)
            ),
            Change::Sends(to) => format!(
                "-- What the AI is sent about {}: {} → {}",
                saved.title(),
                sends_name(kept.ai.privacy),
                sends_name(to)
            ),
        };
        // Owned by the store's job.
        let (name, database, login) = (
            saved.name.clone(),
            saved.database.clone(),
            saved.user.clone(),
        );
        let saving = cx.global::<Local>().ask(move |store| {
            let audit = Audit {
                scope: Scope {
                    connection: &name,
                    database: &database,
                },
                actor: Actor::Person,
                surface: Surface::Work,
                sql: &what,
                question: None,
                approved_by: Some(&login),
                outcome: "ok",
            };
            match change {
                Change::Running(to) => store.set_ai_running(
                    id,
                    protection,
                    (to.access(access), to == Running::Reads),
                    &audit,
                ),
                Change::Sends(privacy) => store.set_ai_privacy(id, privacy, &audit),
            }
        });
        Self::keeping(saving, cx);
    }

    /// Waits for the store to keep something, then shows how it is now.
    fn keeping(
        saving: impl Future<Output = Option<sequelizer_store::Result<()>>> + 'static,
        cx: &Context<Self>,
    ) {
        cx.spawn(async move |view, cx| {
            let kept = saving.await;
            view.update(cx, |view, cx| {
                view.error = match kept {
                    Some(Ok(())) => None,
                    Some(Err(error)) => Some(format!("Not kept: {error}").into()),
                    None => Some("Not kept: Sequelizer's own file is closed.".into()),
                };
                view.changed(cx);
            })
            .ok();
        })
        .detach();
    }

    // ---- The model ----

    fn show_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.shown = Shown::Models;
        self.find.update(cx, |field, cx| field.set_text("", cx));
        self.find.read(cx).focus_handle(cx).focus(window, cx);
        self.look(cx);
        cx.notify();
    }

    /// Asks the servers that are set up which models they have; no other
    /// is looked for.
    fn look(&mut self, cx: &Context<Self>) {
        // Not read yet: `read` asks once it is.
        let providers = self.kept.iter().flat_map(|kept| &kept.providers);
        self.looking = providers
            .filter_map(|provider| Some((known(&provider.vendor)?, provider)))
            .filter(|(vendor, _)| lists(vendor) == Lists::Server)
            .map(|(vendor, provider)| {
                let key = ai::Key::from_kept(provider.key_from);
                // The request's own copy.
                let asking = ai::served(cx.global::<Io>(), vendor, key, provider.address.clone());
                cx.spawn(async move |view, cx| {
                    let models = asking.await.unwrap_or_default();
                    view.update(cx, |view, cx| {
                        view.pulled.put(vendor, models);
                        cx.notify();
                    })
                    .ok();
                })
            })
            .collect();
    }

    /// The models of the providers set up that can answer, those with what
    /// is typed in their names.
    fn choices(&self, cx: &gpui::App) -> Vec<Choice> {
        let Some(kept) = &self.kept else {
            return Vec::new();
        };
        let find = self.find.read(cx).text().trim().to_lowercase();
        let current = kept.model.as_deref();
        let mut choices: Vec<Choice> = kept
            .providers
            .iter()
            .filter_map(|provider| Some((known(&provider.vendor)?, provider)))
            .flat_map(|(vendor, provider)| models_of(vendor, provider, &self.pulled))
            .collect();
        // A server that isn't running lists nothing: the one in use stays.
        if let Some(current) = current
            && !choices.iter().any(|choice| choice.reference == current)
            && let Some((vendor, name)) = current.split_once('/')
            && let Some(vendor) = known(vendor)
        {
            choices.insert(
                0,
                Choice {
                    vendor,
                    reference: current.to_owned(),
                    name: name.to_owned(),
                    price: String::new(),
                },
            );
        }
        choices.retain(|choice| {
            choice.name.to_lowercase().contains(&find) || choice.reference.contains(&find)
        });
        choices
    }

    fn choose(&mut self, model: String, cx: &mut Context<Self>) {
        self.shown = Shown::Panel;
        let saving = cx
            .global::<Local>()
            .ask(move |store| ai::choose(store, &model));
        Self::keeping(saving, cx);
        cx.emit(ControlsEvent::Picked);
        cx.notify();
    }

    fn choose_tier(&mut self, tier: Tier, cx: &mut Context<Self>) {
        let saving = cx
            .global::<Local>()
            .ask(move |store| store.set_ai_tier(ANSWERS, Some(tier)));
        Self::keeping(saving, cx);
        cx.emit(ControlsEvent::Picked);
        self.close(cx);
    }

    // ---- Drawing ----

    /// Who starts its queries and what it is sent, to pick; one not saved
    /// keeps nothing, so there it is said, not offered.
    fn choosers(
        &self,
        kept: &Kept,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> (AnyElement, AnyElement) {
        let running = kept.running();
        let privacy = kept.ai.privacy;
        let sends = privacy.sends_data();
        if self
            .place
            .as_ref()
            .is_none_or(|place| place.saved.is_none())
        {
            return (
                said(running_name(running), palette).into_any_element(),
                said(if sends { "Rows too" } else { "Names only" }, palette).into_any_element(),
            );
        }
        let who = segmented(
            palette,
            "controls-running",
            Running::ALL.map(|running| (running, running_name(running), None)),
            running,
            cx,
            |view, running, window, cx| view.ask(Change::Running(running), window, cx),
        );
        let sent = segmented(
            palette,
            "controls-sends",
            [(false, "Names only", None), (true, "Rows too", None)],
            sends,
            cx,
            move |view, rows, window, cx| {
                let to = AiPrivacy {
                    sample_rows: if rows { SAMPLE_ROWS } else { 0 },
                    ..privacy
                };
                view.ask(Change::Sends(to), window, cx);
            },
        );
        (who.into_any_element(), sent.into_any_element())
    }

    fn panel(&self, kept: &Kept, palette: &Palette, cx: &Context<Self>) -> Div {
        let place = self.place.as_ref();
        let running = kept.running();
        let limits = sequelizer_engine::result::Limits::default()
            .statement_timeout
            .as_secs();
        let title = place.map_or_else(String::new, |place| {
            format!(
                "On {}, {}",
                place.database,
                super::ask::environment_of(place)
            )
        });
        let (who, sent) = self.choosers(kept, palette, cx);
        let model = Button::new("controls-model", model_name(kept.model.as_deref()))
            .small()
            .menu()
            .render(palette)
            .debug_selector(|| "controls-model".to_owned())
            .on_click(cx.listener(|view, _, window, cx| view.show_models(window, cx)));
        div()
            .flex()
            .flex_col()
            .child(div().pb(px(S2)).semibold().child(title))
            .child(line(
                "Model",
                model_means(kept.tiered.as_ref()),
                model,
                palette,
            ))
            .child(line(
                "Running queries",
                match running {
                    Running::ByYou => "It writes them; you run them".to_owned(),
                    Running::Ask | Running::Reads => {
                        format!("Read-only, {limits} s at most")
                    }
                },
                who,
                palette,
            ))
            .child(line(
                "What it is sent",
                personal_said(kept.ai.privacy).to_owned(),
                sent,
                palette,
            ))
            .child(line(
                "Changes to data",
                if kept.access == AiAccess::DraftWrites {
                    "It drafts them; each one waits for you".to_owned()
                } else {
                    "It can write them; you run each one in Query".to_owned()
                },
                said("Never on its own", palette),
                palette,
            ))
            .child(line(
                "This month",
                kept.limit.map_or_else(
                    || "No limit set".to_owned(),
                    |limit| format!("Stops at your limit of {}", usd(limit)),
                ),
                div().semibold().tabular().child(usd(kept.spent)),
                palette,
            ))
            .children(self.trouble(palette))
            .child(
                div()
                    .pt(px(S2))
                    .border_t_1()
                    .border_color(rgb(palette.line))
                    .flex()
                    .child(
                        Button::new("controls-settings", "AI settings")
                            .kind(Kind::Quiet)
                            .small()
                            .render(palette)
                            .debug_selector(|| "controls-settings".to_owned())
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.close(cx);
                                crate::windows::show_settings(crate::settings::Page::General, cx);
                            })),
                    )
                    .child(div().flex_1())
                    .children(self.saved_place().map(|(_, on)| {
                        Button::new("controls-off", format!("Turn AI off for {on}"))
                            .kind(Kind::Quiet)
                            .small()
                            .render(palette)
                            .debug_selector(|| "controls-off".to_owned())
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.shown = Shown::Off;
                                cx.notify();
                            }))
                    })),
            )
    }

    /// The saved connection shown, and its environment's name.
    fn saved_place(&self) -> Option<(&sequelizer_store::SavedConnection, Box<str>)> {
        let place = self.place.as_ref()?;
        Some((place.saved.as_ref()?, super::ask::environment_of(place)))
    }

    /// "Turn AI off for Staging?": said once, since Converse goes with it.
    fn off(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let on = self.saved_place().map_or_else(|| "it".into(), |(_, on)| on);
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(div().semibold().child(format!("Turn AI off for {on}?")))
            .child(div().text_color(rgb(palette.muted)).child(
                "Converse and every Ask button go from this window, and nothing is sent. Your conversations stay. Turn it on again in Settings › General.",
            ))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(S2))
                    .child(
                        Button::new("controls-stay", "Keep it on")
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.shown = Shown::Panel;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("controls-turn-off", "Turn off")
                            .kind(Kind::Primary)
                            .render(palette)
                            .debug_selector(|| "controls-turn-off".to_owned())
                            .on_click(cx.listener(|view, _, _, cx| {
                                // The change's own copy, for the store's thread.
                                let saved = view.saved_place().map(|(saved, _)| saved.clone());
                                view.close(cx);
                                if let Some(saved) = saved {
                                    crate::ai_switch::turn_connection(saved, false, cx);
                                }
                            })),
                    ),
            )
    }

    fn trouble(&self, palette: &Palette) -> Option<Div> {
        self.error.as_ref().map(|error| {
            div()
                .py(px(S1))
                .small()
                .text_color(rgb(palette.danger))
                // A shared string: the clone is a pointer copy.
                .child(error.clone())
        })
    }

    /// One model to pick, the one in use ticked.
    fn model_row(
        at: usize,
        choice: Choice,
        on: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Choice {
            reference,
            name,
            price,
            ..
        } = choice;
        pick_row(("controls-choice", at), name, price, on, palette)
            .debug_selector(move || format!("controls-choice-{at}"))
            .on_click(cx.listener(move |view, _, _, cx| {
                // The click may come again: it keeps its own.
                view.choose(reference.clone(), cx);
            }))
            .into_any_element()
    }

    /// Both models in turn or one of them always, each with what it is
    /// picked for.
    fn tiers(kept: &Kept, stronger: bool, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let ai::Tiered { tier, names, .. } = kept.tiered.as_ref()?;
        let row = |to: Tier, name: SharedString, about: &'static str| {
            let id = match to {
                Tier::First => "tier-first",
                Tier::Stronger => "tier-stronger",
                Tier::Cheaper => "tier-cheaper",
            };
            pick_row(id, name, about, *tier == to && !stronger, palette)
                .debug_selector(move || id.to_owned())
                .on_click(cx.listener(move |view, _, _, cx| view.choose_tier(to, cx)))
        };
        let (first, then) = (&names.first, &names.then);
        let menu = div()
            .flex()
            .flex_col()
            .when(stronger, |d| {
                d.child(
                    div()
                        .px(px(S2))
                        .py(px(S1))
                        .caption()
                        .text_color(rgb(palette.muted))
                        .child(format!("{then} answers the rest of this conversation")),
                )
            })
            .child(row(Tier::First, super::tier::both(names), "lowest cost"))
            .child(row(
                Tier::Stronger,
                format!("Always {then}").into(),
                "fewest mistakes",
            ))
            .child(row(
                Tier::Cheaper,
                format!("Always {first}").into(),
                "never moves up",
            ))
            .child(menu_rule(palette))
            .child(
                menu_row("tier-other", "Another model\u{2026}", None, true, palette)
                    .debug_selector(|| "tier-other".to_owned())
                    .on_click(cx.listener(|view, _, window, cx| view.show_models(window, cx))),
            );
        Some(menu)
    }

    fn model_list(&self, kept: &Kept, palette: &Palette, cx: &Context<Self>) -> Div {
        let current = kept.model.as_deref();
        let choices = self.choices(cx);
        let none = choices.is_empty();
        let mut last = "";
        let rows: Vec<AnyElement> = choices
            .into_iter()
            .enumerate()
            .flat_map(|(at, choice)| {
                let heads = std::mem::replace(&mut last, choice.vendor) != choice.vendor;
                let head = heads.then(|| {
                    div()
                        .flex_none()
                        .px(px(S2))
                        .pt(px(S2))
                        .pb(px(S1))
                        .caption()
                        .text_color(rgb(palette.muted))
                        .child(sequelizer_ai::display_name(choice.vendor))
                        .into_any_element()
                });
                let on = current == Some(choice.reference.as_str());
                let row = Self::model_row(at, choice, on, palette, cx);
                head.into_iter().chain([row])
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S1))
                    .child(
                        icon_button("controls-back", Icon::ChevronLeft, palette.muted, palette)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.shown = Shown::Panel;
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1().semibold().child("Who answers"))
                    .child(
                        div()
                            .caption()
                            .text_color(rgb(palette.muted))
                            .child("$ in / out, a million tokens"),
                    ),
            )
            // Entity handles are cheap references.
            .child(self.find.clone())
            .child(
                div()
                    .id("controls-models")
                    .max_h(px(MODELS))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .children(rows)
                    .when(none, |d| {
                        d.child(
                            div()
                                .p(px(S2))
                                .small()
                                .text_color(rgb(palette.muted))
                                .child("No model by that name from the providers you set up."),
                        )
                    }),
            )
    }

    /// A step further on a protected environment: what it means, and the
    /// database's name to type.
    fn raise(&self, change: Change, palette: &Palette, cx: &Context<Self>) -> Div {
        let (database, on) = self.place.as_ref().map_or_else(
            || (Box::default(), "it".into()),
            |place| {
                // The label's own copy.
                (place.database.clone(), super::ask::environment_of(place))
            },
        );
        let (question, means) = match change {
            Change::Running(Running::Reads) => (
                format!("Let it run reads on {on} without asking?"),
                "Read-only, one at a time, each stopped after its time limit and kept in the audit log.",
            ),
            Change::Running(_) => (
                format!("Let it run reads on {on}?"),
                "Each query waits for you. Read-only, stopped after its time limit and kept in the audit log.",
            ),
            Change::Sends(_) => (
                format!("Send it rows from {on}?"),
                "Up to 50 rows an answer go to the model you chose. Now it is told only names, types and sizes.",
            ),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(div().semibold().child(question))
            .child(div().text_color(rgb(palette.muted)).child(means))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(div().small().medium().child(format!("Type {database}")))
                    // Entity handles are cheap references.
                    .child(self.typed.clone()),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(S2))
                    .child(
                        Button::new("controls-keep", "Keep it as it is")
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.shown = Shown::Panel;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("controls-allow", "Allow")
                            .kind(Kind::Primary)
                            .disabled(!self.typed_right(cx))
                            .render(palette)
                            .debug_selector(|| "controls-allow".to_owned())
                            .on_click(cx.listener(|view, _, _, cx| view.allow(cx))),
                    ),
            )
    }
}

impl Render for Controls {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        if matches!(self.shown, Shown::Panel | Shown::Tier { .. })
            && !self.focus.contains_focused(window, cx)
        {
            self.focus.focus(window, cx);
        }
        let root = div()
            .track_focus(&self.focus)
            .text_color(rgb(palette.work_text))
            .body()
            .capture_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    view.close(cx);
                    cx.stop_propagation();
                }
            }));
        let body = match (&self.shown, &self.kept) {
            // Drawn once it is read, a moment later: never half of it.
            (Shown::Nothing, _) | (_, None) => {
                return root.into_any_element();
            }
            (Shown::Tier { stronger }, Some(kept)) => {
                let Some(menu) = Self::tiers(kept, *stronger, palette, cx) else {
                    return root.into_any_element();
                };
                let menu = menu_panel(palette)
                    .occlude()
                    .w(px(TIER))
                    .on_mouse_down_out(cx.listener(|view, _, _, cx| view.close(cx)))
                    .child(menu);
                return root.child(menu).into_any_element();
            }
            (Shown::Panel, Some(kept)) => self.panel(kept, palette, cx),
            (Shown::Models, Some(kept)) => self.model_list(kept, palette, cx),
            (Shown::Raise(change), Some(_)) => self.raise(*change, palette, cx),
            (Shown::Off, Some(_)) => self.off(palette, cx),
        };
        root.child(
            menu_panel(palette)
                .occlude()
                .w(px(PANEL))
                .p(px(S3))
                .on_mouse_down_out(cx.listener(|view, _, _, cx| view.close(cx)))
                .child(body),
        )
        .into_any_element()
    }
}

/// One setting: its name, what it means, and its control.
fn line(
    name: &'static str,
    means: String,
    control: impl IntoElement,
    palette: &Palette,
) -> impl IntoElement {
    div()
        .min_h(px(52.))
        .py(px(S2))
        .flex()
        .items_center()
        .gap(px(S3))
        .border_t_1()
        .border_color(rgb(palette.line))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(div().child(name))
                .child(div().caption().text_color(rgb(palette.muted)).child(means)),
        )
        .child(div().flex_none().child(control))
}

/// When the model picked answers.
fn model_means(tiered: Option<&ai::Tiered>) -> String {
    match tiered {
        Some(ai::Tiered { tier, names, .. }) if *tier == Tier::First => {
            format!(
                "Where {} isn\u{2019}t sure, for every connection",
                names.first
            )
        }
        Some(ai::Tiered { tier, names, .. }) if *tier == Tier::Cheaper => {
            format!("Not asked: {} always answers", names.first)
        }
        _ => "For every connection".to_owned(),
    }
}

/// Something that isn't chosen here, said where its choice would be.
fn said(words: &'static str, palette: &Palette) -> Div {
    div().small().text_color(rgb(palette.muted)).child(words)
}

const fn running_name(running: Running) -> &'static str {
    match running {
        Running::ByYou => "You do",
        Running::Ask => "Ask me",
        Running::Reads => "Run reads",
    }
}

const fn sends_name(privacy: AiPrivacy) -> &'static str {
    if privacy.sends_data() {
        "rows too"
    } else {
        "names only"
    }
}

/// What happens to personal columns, in the words of the row under it.
const fn personal_said(privacy: AiPrivacy) -> &'static str {
    match (privacy.sends_data(), privacy.personal) {
        (false, _) => "Names, types and sizes. No rows",
        (true, Personal::Never) => "Personal columns are left out",
        (true, Personal::Redacted) => "Personal columns go as <redacted>",
        (true, Personal::Sent) => "Personal columns too",
    }
}

/// `vendor/model` as people say it: its own name, where the catalog has one.
pub(super) fn model_name(reference: Option<&str>) -> SharedString {
    let Some(reference) = reference else {
        return "Choose one".into();
    };
    crate::settings::catalog_model(reference).map_or_else(
        || {
            let name = reference
                .split_once('/')
                .map_or(reference, |(_, name)| name);
            SharedString::from(name.to_owned())
        },
        |model| SharedString::from(model.display_name().to_owned()),
    )
}

/// The vendor's own name for itself, if rig knows it.
fn known(vendor: &str) -> Option<&'static str> {
    sequelizer_ai::providers()
        .map(sequelizer_ai::ProviderInfo::vendor)
        .find(|known| *known == vendor)
}

/// The models of `vendor` that can answer here: current ones that call
/// tools; of a server, those it has.
fn models_of(vendor: &'static str, provider: &AiProvider, served: &ai::Served) -> Vec<Choice> {
    if vendor == ai::LLAMACPP {
        return vec![Choice {
            vendor,
            reference: format!("{vendor}/{}", ai::LLAMACPP_MODEL),
            name: "The model llama-server loaded".to_owned(),
            price: "free".to_owned(),
        }];
    }
    if matches!(lists(vendor), Lists::Server | Lists::Typed) {
        let local = sequelizer_ai::group(vendor) == Group::OnThisMac;
        return served
            .offers(provider)
            .into_iter()
            .filter(|model| model.calls_tools != Some(false))
            .map(|model| {
                let reference = format!("{vendor}/{}", model.id);
                let price = match crate::settings::catalog_model(&reference) {
                    Some(listed) => price(listed),
                    None if local => "free".to_owned(),
                    None => String::new(),
                };
                Choice {
                    vendor,
                    reference,
                    name: model.id.into(),
                    price,
                }
            })
            .collect();
    }
    let found: Vec<_> = if sequelizer_ai::in_account(vendor) {
        sequelizer_ai::account_models(vendor, provider.address.as_deref())
    } else {
        sequelizer_ai::models(vendor)
            .filter(|model| !model.deprecated() && model.calls_tools())
            .collect()
    };
    found
        .into_iter()
        .map(|model| Choice {
            vendor,
            reference: format!("{vendor}/{}", model.id()),
            name: model.display_name().to_owned(),
            price: price(model),
        })
        .collect()
}
