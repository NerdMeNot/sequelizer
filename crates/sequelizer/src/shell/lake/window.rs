//! Lake in its window: the section's hold, and what its events do.

use gpui::{Context, Entity, Focusable as _, Subscription, Window, prelude::*};
use sequelizer_engine::{ObjectKind, Surface};

use super::{LakeEvent, LakePages};
use crate::connect::Ask;
use crate::local::Local;
use crate::shell::{Pending, Shell};
use crate::windows::{self, Then};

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
            view.set_place(said.into(), &place.connection, self.saved.as_ref(), cx);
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
            // The section's own: it shows the page itself.
            LakeEvent::Upkeep => {}
            LakeEvent::Watched(found) => self.watched(*found, cx),
            LakeEvent::CatalogServer => self.open_catalog_server(cx),
        }
    }

    /// The server the lake's catalog is on, in Monitor: the connection
    /// saved for that database, or the form for one, filled in but for
    /// its password, which stays with the lake.
    fn open_catalog_server(&self, cx: &Context<Self>) {
        let Some(lake) = &self.saved else {
            return;
        };
        let (host, port) = (lake.host.clone(), lake.port); // the task's own
        let database = lake.database.clone();
        let url = sequelizer_pg::url_of((&host, port), &lake.user, &database, lake.tls);
        let asking = cx.global::<Local>().ask(|store| store.connections());
        cx.spawn(async move |_, cx| {
            let saved = asking.await.and_then(Result::ok).unwrap_or_default();
            let same = saved.iter().find(|one| {
                one.lake.is_none()
                    && one.host == host
                    && one.port == port
                    && one.database == database
            });
            let id = same.map(|one| one.id);
            cx.update(|cx| match id {
                Some(id) => {
                    windows::open_saved(id, Then::See(Pending::Monitor), windows::Place::Here, cx);
                }
                None => windows::show_launcher(Ask::New(Some(url.into())), cx),
            });
        })
        .detach();
    }
}
