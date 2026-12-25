//! Lake in its window: the section's hold, and what its events do.

use gpui::{Context, Entity, Focusable as _, Subscription, Window, prelude::*};
use sequelizer_engine::{ObjectKind, Surface};

use super::{LakeEvent, LakePages};
use crate::shell::Shell;

/// The section, kept while other sections are shown.
pub(in crate::shell) struct LakeHold {
    pub view: Entity<LakePages>,
    _events: Subscription,
}

impl LakeHold {
    pub(in crate::shell) fn new(window: &Window, cx: &mut Context<Shell>) -> Self {
        let view = cx.new(LakePages::new);
        let events = cx.subscribe_in(&view, window, |shell, _, event, window, cx| {
            shell.on_lake(event, window, cx);
        });
        Self {
            view,
            _events: events,
        }
    }
}

impl Shell {
    pub(in crate::shell) fn lake_shown(&self) -> bool {
        self.surface == Surface::Lake
    }

    /// Shows Lake, read again.
    pub(in crate::shell) fn open_lake(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.surface = Surface::Lake;
        self.refresh_tray(cx);
        let view = &self.lake.view;
        view.update(cx, |view, cx| view.look(cx));
        view.read(cx).focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// Tells Lake which lake the window is on.
    pub(in crate::shell) fn place_lake(&self, cx: &mut Context<Self>) {
        let Some(place) = self
            .place_here()
            .filter(|place| place.connection.capabilities().snapshots)
        else {
            return;
        };
        let said = match &place.environment {
            Some(on) => format!("{} on {}", place.database, on.name),
            None => place.database.to_string(),
        };
        let shown = self.lake_shown();
        self.lake.view.update(cx, |view, cx| {
            view.set_place(said.into(), &place.connection, cx);
            if shown {
                view.look(cx);
            }
        });
    }

    pub(in crate::shell) fn on_lake(
        &mut self,
        event: &LakeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            LakeEvent::Sql(sql) => self.new_tab(sql, window, cx),
            LakeEvent::Open { schema, name } => {
                self.open_object(schema, name, ObjectKind::Table, true, true, window, cx);
            }
        }
    }
}
