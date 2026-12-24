//! "One thing I noticed while reading it": sessions waiting on a table an
//! answer has just read, found by code from the server's statistics. It
//! leads to Monitor, or to the SQL that ends the wait, which the person
//! runs; the model is told nothing of it.

use std::rc::Rc;
use std::time::{Duration, SystemTime};

use gpui::{Context, Div, ParentElement, Styled, WeakEntity, div, prelude::*, px};
use sequelizer_engine::monitor::Held;
use sequelizer_sql::tables_in;

use super::ask::view::{beside, card, foot, head, unix};
use super::{Assistant, AssistantEvent};
use crate::assets::Icon;
use crate::db;
use crate::theme::Palette;
use crate::theme::size::{S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::Button;
use crate::units;

/// A wait shorter than this is how a busy database works, not news.
const WAITED: Duration = if cfg!(test) {
    Duration::ZERO
} else {
    db::WAITED
};

/// The wait, and when it was read.
#[derive(Debug, Clone)]
pub(super) struct Noticed {
    held: Rc<Held>,
    at: SystemTime,
}

impl Assistant {
    /// Looks whether anybody waits on the tables the newest answer read:
    /// one small read of the statistics, on the window's connection, once
    /// the answer is shown. Where it can't be read, nothing is said.
    pub(super) fn look_for_waits(&self, cx: &Context<Self>) {
        let Some(turn) = self.turns.last() else {
            return;
        };
        let asking = turn.ask.as_ref().filter(|asking| asking.ran.is_some());
        let sql = asking.and_then(|asking| asking.sql.as_deref());
        let (Some(sql), Some(place)) = (sql, &self.place) else {
            return;
        };
        if !place.connection.capabilities().has_monitor() {
            return;
        }
        let tables = tables_in(self.dialect(), sql, &self.whole, &[]);
        if tables.is_empty() {
            return;
        }
        let id = turn.id;
        let reading = place.connection.held(tables, WAITED);
        cx.spawn(async move |this, cx| {
            let Ok(Some(held)) = reading.await else {
                return;
            };
            this.update(cx, |assistant, cx| {
                if let Some(turn) = assistant.turns.iter_mut().find(|turn| turn.id == id) {
                    turn.noticed = Some(Noticed {
                        held: Rc::new(held),
                        at: SystemTime::now(),
                    });
                    cx.notify();
                }
            })
            // The window closed meanwhile.
            .ok();
        })
        .detach();
    }
}

/// What was noticed, under the answer.
pub(super) fn noticed_view(
    this: &WeakEntity<Assistant>,
    turn: u64,
    noticed: &Noticed,
    palette: &Palette,
) -> Div {
    let press = |event: fn(Rc<Held>) -> AssistantEvent| {
        let (this, held) = (WeakEntity::clone(this), Rc::clone(&noticed.held));
        move |_: &gpui::ClickEvent, _: &mut gpui::Window, cx: &mut gpui::App| {
            this.update(cx, |_, cx| cx.emit(event(Rc::clone(&held))))
                // The window closed meanwhile.
                .ok();
        }
    };
    let ago = units::ago(unix(SystemTime::now()), unix(noticed.at));
    div()
        .flex()
        .flex_col()
        .gap(px(S3))
        .child(div().prose().child("One thing I noticed while reading it:"))
        .child(
            card(palette)
                .debug_selector(|| "noticed".to_owned())
                .child(head(
                    Icon::Lock,
                    "Something is waiting on this table".to_owned(),
                    palette,
                ))
                .child(div().px(px(S4)).pb(px(S3)).child(noticed.held.said()))
                .child(
                    foot(palette)
                        .gap(px(S2))
                        .child(
                            Button::new(("noticed-see", turn), "See it in Monitor")
                                .icon(Icon::Pulse)
                                .render(palette)
                                .debug_selector(|| "noticed-see".to_owned())
                                .on_click(press(AssistantEvent::Waits)),
                        )
                        .child(
                            Button::new(("noticed-end", turn), "Open the SQL to end it")
                                .icon(Icon::Code)
                                .render(palette)
                                .debug_selector(|| "noticed-end".to_owned())
                                .on_click(press(AssistantEvent::EndWait)),
                        )
                        .child(beside(format!("read {ago}"), palette.muted)),
                ),
        )
}
