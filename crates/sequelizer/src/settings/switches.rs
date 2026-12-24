//! The AI switches, at the top of Settings › AI: one for the whole app,
//! one per saved connection, and how a new protected connection starts.
//! While the app's is off, they are all the AI section shows.

use gpui::{
    Context, Div, IntoElement, ParentElement, SharedString, Styled, div, prelude::*, px, rgb,
};
use sequelizer_engine::AiAccess;

use super::access::{Conn, environment_cell};
use super::{Saved, Settings, card, cell, heading, note};
use crate::ai_switch;
use crate::connect::engine_mark;
use crate::theme::Palette;
use crate::theme::size::{S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::segmented;

/// On and off, as every switch says them.
pub const ON_OFF: [(bool, &str, Option<u32>); 2] = [(true, "On", None), (false, "Off", None)];

/// How far the AI goes on `conn` while it is on, in a few words.
fn goes(conn: &Conn) -> String {
    let runs = match (conn.saved.ai_access, conn.ai.unasked) {
        (AiAccess::SuggestOnly, _) => "Suggests only, runs nothing",
        (AiAccess::Read | AiAccess::DraftWrites, false) => "Asks before each read",
        (AiAccess::Read | AiAccess::DraftWrites, true) => "Runs reads",
    };
    let sent = if conn.ai.privacy.sends_data() {
        "rows too"
    } else {
        "names only"
    };
    format!("{runs}, {sent}")
}

impl Settings {
    /// The AI section while AI is off in the app: how to turn it on, and
    /// nothing else.
    pub(super) fn off_page(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(self.title(palette, "AI", "Everything else works without it.", cx))
            .child(app_card(palette, cx))
    }

    /// Both switches, then how new protected connections start.
    pub(super) fn switches(saved: &Saved, palette: &Palette, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(app_card(palette, cx))
            .when(!saved.connections.is_empty(), |d| {
                d.child(
                    card(palette)
                        .child(heading(
                            palette,
                            "Connection by connection",
                            "both this and the one above must be on",
                        ))
                        .child(
                            div().flex().flex_col().children(
                                saved
                                    .connections
                                    .iter()
                                    .map(|conn| connection_row(conn, palette, cx)),
                            ),
                        )
                        .child(starts(palette, cx)),
                )
            })
    }
}

fn app_card(palette: &Palette, cx: &Context<Settings>) -> Div {
    let trouble = ai_switch::trouble(cx);
    card(palette)
        .child(
            div()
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
                            "Off takes Converse and every “Ask” button away, everywhere. Nothing is sent anywhere, and nothing is deleted.",
                        )),
                )
                .child(div().flex_none().child(segmented(
                    palette,
                    "ai-app",
                    ON_OFF,
                    ai_switch::in_app(cx),
                    cx,
                    |_, on, _, cx| ai_switch::turn_app(on, cx),
                ))),
        )
        .children(trouble.map(|why| div().small().text_color(rgb(palette.danger)).child(why)))
}

fn connection_row(conn: &Conn, palette: &Palette, cx: &Context<Settings>) -> impl IntoElement {
    let id = conn.saved.id;
    let on = ai_switch::on(Some(id), cx);
    div()
        .flex()
        .items_center()
        .gap(px(S3))
        .py(px(S2))
        .border_b_1()
        .border_color(rgb(palette.line))
        .child(engine_mark(conn.saved.engine, 22., palette))
        .child(
            cell(200.)
                .semibold()
                .truncate()
                .child(conn.saved.name.to_string()),
        )
        .child(environment_cell(palette, &conn.saved.environment))
        .child(
            cell(0.)
                .truncate()
                .small()
                .text_color(rgb(palette.muted))
                .child(if on {
                    goes(conn)
                } else {
                    "Nothing is sent".to_owned()
                }),
        )
        .child(div().flex_none().child(segmented(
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
        )))
}

fn starts(palette: &Palette, cx: &Context<Settings>) -> Div {
    let off = ai_switch::read(cx).is_some_and(|switches| switches.protected_start_off);
    div()
        .flex()
        .items_center()
        .gap(px(S4))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child("New protected connections start at"),
        )
        .child(div().flex_none().child(segmented(
            palette,
            "ai-protected",
            [(true, "Off", None), (false, "Suggest only", None)],
            off,
            cx,
            |_, off, _, cx| ai_switch::start_protected_off(off, cx),
        )))
}
