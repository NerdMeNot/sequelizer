//! Settings › General: light or dark, then whether AI is on, who answers and with which model,
//! what a month may cost, and the switch of every saved connection, each
//! pressed for what the AI may do there. While the app's switch is off,
//! nothing else of AI is shown.

use std::time::SystemTime;

use gpui::{
    AnyElement, Context, Div, Focusable as _, IntoElement, ParentElement, SharedString, Styled,
    div, prelude::*, px, rgb,
};
use sequelizer_ai::Group;
use sequelizer_engine::AiAccess;
use sequelizer_store::{AiProvider, KeyFrom};

use super::access::{Conn, environment_cell};
use super::outside::outside_row;
use super::{
    Editing, Nearby, Page, Saved, Settings, catalog_model, cell, known, month, note, row, sheet,
    title, trouble_box, usd,
};
use crate::ai_switch;
use crate::assets::Icon;
use crate::connect::engine_mark;
use crate::theme::size::{ICON, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::theme::{self, Choice, Palette};
use crate::ui::{Button, Kind, icon, segmented};

/// On and off, as every switch says them.
pub const ON_OFF: [(bool, &str, Option<u32>); 2] = [(true, "On", None), (false, "Off", None)];

/// How far the AI goes on `conn` while it is on, in a few words.
fn goes(conn: &Conn) -> String {
    let runs = match (conn.saved.ai_access, conn.ai.unasked) {
        (AiAccess::SuggestOnly, _) => "Suggests only, runs nothing",
        (AiAccess::Read | AiAccess::DraftWrites, false) => "Asks first",
        (AiAccess::Read | AiAccess::DraftWrites, true) => "Reads",
    };
    let sent = match (conn.ai.privacy.sends_data(), conn.saved.ai_access) {
        (true, _) => ", rows too",
        (false, AiAccess::SuggestOnly) => "",
        (false, _) => ", names only",
    };
    format!("{runs}{sent}")
}

/// Where a provider's key is, in a few words.
fn key_said(provider: &AiProvider, vendor: &str) -> &'static str {
    match provider.key_from {
        KeyFrom::Keychain => "Key kept on this Mac",
        KeyFrom::Environment => "Key from the environment",
        KeyFrom::None if sequelizer_ai::group(vendor) == Group::OnThisMac => "Runs on this Mac",
        KeyFrom::None => "No key",
    }
}

/// A row that says one thing and what goes with it, and ends in a button.
pub(super) fn said_row(
    which: impl Into<Option<Icon>>,
    name: impl Into<SharedString>,
    about: impl Into<SharedString>,
    then: impl IntoElement,
    palette: &Palette,
) -> Div {
    row(palette)
        .child(
            // One that belongs to the row over it has no mark of its own.
            div()
                .size(px(ICON))
                .flex_none()
                .children(which.into().map(|which| icon(which, ICON, palette.muted))),
        )
        .child(div().flex_none().medium().child(name.into()))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .small()
                .text_color(rgb(palette.muted))
                .child(about.into()),
        )
        .child(then)
}

impl Settings {
    pub(super) fn general(&self, saved: &Saved, palette: &Palette, cx: &Context<Self>) -> Div {
        let on = ai_switch::in_app(cx);
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(title(palette, "General", ""))
            .child(sheet(palette).child(look_row(palette, cx)))
            .child(sheet(palette).child(app_row(palette, cx)).when(on, |d| {
                d.children(self.answering(saved, palette, cx))
                    .child(outside_row(saved, palette, cx))
            }))
            .children(self.failure().map(|trouble| trouble_box(palette, trouble)))
            .when(on && !saved.connections.is_empty(), |d| {
                d.child(connections(saved, palette, cx))
                    .child(starts(palette, cx))
            })
    }

    /// Who answers, with which model, and what a month may cost.
    fn answering(&self, saved: &Saved, palette: &Palette, cx: &Context<Self>) -> Vec<AnyElement> {
        let go = |id: SharedString, label: &'static str, kind: Kind, page: Page| {
            let named = id.clone(); // a cheap shared string
            Button::new(id, label)
                .kind(kind)
                .render(palette)
                .debug_selector(move || named.to_string())
                .on_click(cx.listener(move |settings, _, window, cx| {
                    settings.show(page, window, cx);
                }))
        };
        let providers = saved.providers.iter().filter_map(|provider| {
            let vendor = known(&provider.vendor)?.vendor();
            let id = SharedString::from(format!("provider-{vendor}"));
            let keyless = self.lacks_key(vendor);
            let (does, kind) = if keyless {
                ("Paste the key", Kind::Primary)
            } else {
                ("Change", Kind::Quiet)
            };
            let change = go(id, does, kind, Page::Provider(vendor));
            let name = sequelizer_ai::display_name(vendor);
            let said = if keyless {
                "Its key is needed again"
            } else {
                key_said(provider, vendor)
            };
            Some(said_row(Icon::Lock, name, said, change, palette).into_any_element())
        });
        let found = self.found().into_iter().map(|(vendor, how)| {
            let id = SharedString::from(format!("found-{vendor}"));
            let use_it = go(id, "Use it", Kind::Quiet, Page::Add(Some(vendor)));
            let name = sequelizer_ai::display_name(vendor);
            said_row(Icon::Chip, name, how, use_it, palette).into_any_element()
        });
        let nobody = saved.providers.is_empty();
        let more = if nobody {
            let looking = self
                .nearby
                .iter()
                .any(|(_, nearby)| matches!(nearby, Nearby::Looking { .. }));
            let said = if looking {
                "Looking for a model on this Mac\u{2026}"
            } else {
                "With your own key, or a model on this Mac"
            };
            let choose = go(
                "add-provider".into(),
                "Choose who does",
                Kind::Primary,
                Page::Add(None),
            );
            said_row(Icon::Chat, "Nobody answers yet", said, choose, palette).into_any_element()
        } else {
            row(palette)
                .id("add-provider")
                .debug_selector(|| "add-provider".to_owned())
                .cursor_pointer()
                .hover(|s| s.bg(rgb(palette.hover)))
                .text_color(rgb(palette.muted))
                .child(icon(Icon::Plus, ICON, palette.muted))
                .child("Add a provider")
                .on_click(cx.listener(|settings, _, window, cx| {
                    settings.show(Page::Add(None), window, cx);
                }))
                .into_any_element()
        };
        let model = (!nobody).then(|| {
            let chosen = saved.model.as_deref();
            let name = chosen.map_or_else(
                || "None picked yet".to_owned(),
                |chosen| {
                    catalog_model(chosen).map_or_else(
                        || {
                            chosen
                                .split_once('/')
                                .map_or(chosen, |(_, id)| id)
                                .to_owned()
                        },
                        |model| model.display_name().to_owned(),
                    )
                },
            );
            let change = go("pick-model".into(), "Change", Kind::Quiet, Page::Pick);
            said_row(Icon::Sparkle, "Model", name, change, palette).into_any_element()
        });
        providers
            .chain(found)
            .chain(std::iter::once(more))
            .chain(model)
            .chain(self.tier_rows(saved, palette, cx))
            .chain((!nobody).then(|| self.limit_row(saved, palette, cx).into_any_element()))
            .collect()
    }

    /// This month's spend against the limit, and changing the limit.
    fn limit_row(&self, saved: &Saved, palette: &Palette, cx: &Context<Self>) -> Div {
        let (_, this_month, next_month) = month(SystemTime::now());
        let spent = usd(saved.spend.total_usd());
        let said = match saved.limit {
            Some(limit) if saved.tier.is_some() && self.editing != Some(Editing::Limit) => format!(
                "{spent} of {} since 1 {this_month}. Both models count",
                usd(limit)
            ),
            Some(limit) => format!(
                "{spent} of {} since 1 {this_month}. At the limit AI pauses until 1 {next_month}",
                usd(limit)
            ),
            None => format!("{spent} since 1 {this_month}, no limit"),
        };
        if self.editing == Some(Editing::Limit) {
            let save = Button::new("limit-save", "Save")
                .render(palette)
                .on_click(cx.listener(|settings, _, _, cx| settings.save_limit(cx)));
            // An entity handle is a cheap reference.
            let field = div().w(px(140.)).child(self.limit.clone());
            let then = div()
                .flex()
                .items_center()
                .gap(px(S2))
                .child(field)
                .child(save);
            let about = self.limit_error.unwrap_or("Dollars, or empty for no limit");
            return said_row(Icon::Gauge, "Monthly limit", about, then, palette);
        }
        let label = if saved.limit.is_some() {
            "Change"
        } else {
            "Set one"
        };
        let edit = Button::new("limit-edit", label)
            .kind(Kind::Quiet)
            .render(palette)
            .on_click(cx.listener(|settings, _, window, cx| {
                let limit = settings.saved.as_ref().and_then(|saved| saved.limit);
                let now = limit.map_or_else(String::new, |limit| limit.to_string());
                settings.limit.update(cx, |field, cx| {
                    field.set_text(&now, cx);
                    field.focus_handle(cx).focus(window, cx);
                });
                settings.editing = Some(Editing::Limit);
                cx.notify();
            }));
        said_row(Icon::Gauge, "Monthly limit", said, edit, palette)
    }
}

/// Light, dark, or as the computer is.
fn look_row(palette: &Palette, cx: &Context<Settings>) -> Div {
    let picked = theme::choice(cx);
    let said = match picked {
        Choice::System => "As your computer is, and it changes when that does",
        Choice::Light | Choice::Dark => "Every window at once",
    };
    div()
        .p(px(S4))
        .flex()
        .items_center()
        .gap(px(S4))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(S1))
                .child(div().semibold().child("Light or dark"))
                .child(note(palette, said))
                .children(
                    theme::trouble(cx)
                        .map(|why| div().small().text_color(rgb(palette.danger)).child(why)),
                ),
        )
        .child(segmented(
            palette,
            "look",
            [
                (Choice::Light, "Light", None),
                (Choice::Dark, "Dark", None),
                (Choice::System, "System", None),
            ],
            picked,
            cx,
            |_, choice, _, cx| theme::choose(choice, cx),
        ))
}

/// The switch over everything.
fn app_row(palette: &Palette, cx: &Context<Settings>) -> Div {
    div()
        .p(px(S4))
        .flex()
        .items_center()
        .gap(px(S4))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(S1))
                .child(div().semibold().child("AI in Sequelizer"))
                .child(note(
                    palette,
                    "Off takes Converse and every \u{201c}Ask\u{201d} button away, everywhere. \
                     Nothing is sent anywhere, and nothing is deleted.",
                ))
                .children(
                    ai_switch::trouble(cx)
                        .map(|why| div().small().text_color(rgb(palette.danger)).child(why)),
                ),
        )
        .child(segmented(
            palette,
            "ai-app",
            ON_OFF,
            ai_switch::in_app(cx),
            cx,
            |_, on, _, cx| ai_switch::turn_app(on, cx),
        ))
}

fn connections(saved: &Saved, palette: &Palette, cx: &Context<Settings>) -> Div {
    sheet(palette)
        .child(
            div()
                .h(px(44.))
                .px(px(S4))
                .flex()
                .items_center()
                .gap(px(S3))
                .child(div().flex_1().semibold().child("Connection by connection"))
                .child(note(palette, "Both this and the one above must be on")),
        )
        .children(
            saved
                .connections
                .iter()
                .map(|conn| connection_row(conn, palette, cx)),
        )
}

/// One saved connection, pressed for what the AI may do on it.
fn connection_row(conn: &Conn, palette: &Palette, cx: &Context<Settings>) -> impl IntoElement {
    let id = conn.saved.id;
    let on = ai_switch::on(Some(id), cx);
    let said = if on {
        goes(conn)
    } else {
        "Nothing is sent".to_owned()
    };
    let open = div()
        .id(SharedString::from(format!("ai-open-{id}")))
        .debug_selector(move || format!("ai-open-{id}"))
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .items_center()
        .gap(px(S3))
        .cursor_pointer()
        .child(engine_mark(conn.saved.engine, 20., palette))
        .child(
            cell(170.)
                .medium()
                .truncate()
                .child(match &conn.saved.apart {
                    Some(apart) => format!("{} ({apart})", conn.saved.group.name),
                    None => conn.saved.group.name.to_string(),
                }),
        )
        .child(environment_cell(palette, &conn.saved.environment))
        .child(
            cell(0.)
                .truncate()
                .small()
                .text_color(rgb(palette.muted))
                .child(said),
        )
        .child(icon(Icon::ChevronRight, ICON, palette.muted))
        .on_click(cx.listener(move |settings, _, window, cx| {
            settings.show(Page::Connection(Some(id)), window, cx);
        }));
    row(palette)
        .hover(|s| s.bg(rgb(palette.hover)))
        .child(open)
        .child(segmented(
            palette,
            SharedString::from(format!("ai-on-{id}")),
            ON_OFF,
            on,
            cx,
            move |settings, on, _, cx| {
                if let Some(conn) = settings.conn(id) {
                    // The change's own copy: it is made on the store's thread.
                    ai_switch::turn_connection(conn.saved.clone(), on, cx);
                }
            },
        ))
}

fn starts(palette: &Palette, cx: &Context<Settings>) -> Div {
    let off = ai_switch::read(cx).is_some_and(|switches| switches.protected_start_off);
    div()
        .px(px(S4))
        .flex()
        .items_center()
        .gap(px(S4))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child("New protected connections start at"),
        )
        .child(segmented(
            palette,
            "ai-protected",
            [(true, "Off", None), (false, "Suggest only", None)],
            off,
            cx,
            |_, off, _, cx| ai_switch::start_protected_off(off, cx),
        ))
}
