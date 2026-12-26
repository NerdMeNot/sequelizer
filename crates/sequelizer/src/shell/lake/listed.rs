//! Catalog: how the database that lists the lake is doing. Everyone who
//! uses the lake waits on it, so it is watched as a server is: how soon
//! it answers, who waits there and how full it is, and what the lake's
//! list takes up. The rest of what a server says is Monitor's, on a
//! connection of its own; a catalog in a file has nobody waiting for it.

use gpui::{
    AnyElement, Context, Div, EventEmitter, IntoElement, ParentElement, Render, SharedString,
    Styled, Task, Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::lake::LakeCatalog;
use sequelizer_store::SavedConnection;

use super::LakeEvent;
use crate::db::{CatalogNow, CatalogServer, Connection};
use crate::motion::{Refresh, soon};
use crate::shell::monitor::figure_card;
use crate::shell::optimise::page::page;
use crate::theme::size::{HAIR, S2, S3};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, dot, tip};
use crate::units::{bytes, duration, going_on};

/// Where a saved lake's catalog is, as its page says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Where {
    said: SharedString,
    /// On a server, which can be opened as a connection of its own.
    server: bool,
}

impl Where {
    pub(super) fn of(saved: &SavedConnection) -> Option<Self> {
        let place = saved.lake.as_ref()?;
        Some(match &place.catalog {
            LakeCatalog::Postgres { .. } => Self {
                said: format!("{} on {}:{}", saved.database, saved.host, saved.port).into(),
                server: true,
            },
            file => Self {
                said: file.path().unwrap_or_default().to_owned().into(),
                server: false,
            },
        })
    }
}

#[derive(Default)]
pub(in crate::shell) struct Listed {
    connection: Option<Connection>,
    /// Not known for a connection that isn't saved.
    place: Option<Where>,
    read: Option<CatalogNow>,
    /// The last read's failure; what was read before stays under it.
    failed: Option<SharedString>,
    reading: Option<Task<()>>,
}

impl EventEmitter<LakeEvent> for Listed {}

impl Listed {
    pub(super) fn set(&mut self, connection: &Connection, place: Option<Where>) {
        *self = Self {
            connection: Some(connection.clone()), // a handle on its queue
            place,
            ..Self::default()
        };
    }

    pub(super) const fn is_read(&self) -> bool {
        self.read.is_some() || self.failed.is_some()
    }

    /// For tests: what was last read.
    #[cfg(all(test, feature = "server-tests"))]
    pub(in crate::shell) const fn now(&self) -> Option<&CatalogNow> {
        self.read.as_ref()
    }

    pub(super) fn read_again(&mut self, cx: &mut Context<Self>) {
        let Some(connection) = &self.connection else {
            return;
        };
        let asking = connection.catalog_now();
        self.reading = Some(cx.spawn(async move |view, cx| {
            let read = asking.await;
            view.update(cx, |view, cx| {
                view.reading = None;
                match read {
                    Ok(read) => {
                        // The dot on the rail says what was just read.
                        if let Some(trouble) = read.server.as_ref().and_then(|s| s.trouble) {
                            cx.emit(LakeEvent::Watched(trouble));
                        }
                        view.read = Some(read);
                        view.failed = None;
                    }
                    Err(error) => view.failed = Some(error.to_string().into()),
                }
                cx.notify();
            })
            // The window closed meanwhile.
            .ok();
        }));
        cx.notify();
    }

    fn figures(now: &CatalogNow, palette: &Palette) -> Div {
        let ink = palette.work_text;
        let answers = figure_card("Answers in", duration(now.answered_in), "", ink, palette);
        let row = div().flex().gap(px(S3)).child(answers);
        let Some(server) = &now.server else {
            return row.child(figure_card("Size", bytes(now.bytes), "", ink, palette));
        };
        let size = figure_card(
            "The lake\u{2019}s list",
            bytes(now.bytes),
            format!("of {} there", bytes(server.database_bytes)),
            ink,
            palette,
        );
        row.children(Self::busy(server, palette)).child(size)
    }

    /// Who waits there, and how full it is.
    fn busy(server: &CatalogServer, palette: &Palette) -> Vec<Div> {
        let Some(found) = server.trouble else {
            return Vec::new();
        };
        let hot = |is: bool| {
            if is {
                palette.danger
            } else {
                palette.work_text
            }
        };
        let waited = std::time::Duration::from_secs(found.waited);
        vec![
            figure_card(
                "Waiting on a lock",
                found.waiting.to_string(),
                match found.waiting {
                    0 => "sessions".to_owned(),
                    1 => format!("session, for {}", going_on(waited)),
                    _ => format!("sessions, up to {}", going_on(waited)),
                },
                hot(found.waiting > 0),
                palette,
            ),
            figure_card(
                "Connections",
                found.connections.to_string(),
                format!("of {}", found.allowed),
                hot(found.is_almost_full()),
                palette,
            ),
        ]
    }

    /// What needs a person, and that it is everyone's.
    fn trouble(server: &CatalogServer, palette: &Palette) -> Option<Div> {
        let said = server.trouble.as_ref()?.said()?;
        Some(
            div()
                .debug_selector(|| "catalog-trouble".to_owned())
                .flex()
                .items_center()
                .gap(px(S2))
                .child(dot(palette.danger, 8.))
                .child(div().flex_1().min_w_0().child(format!(
                    "{said}. While the catalog is held up, so is everyone who changes the lake."
                ))),
        )
    }

    fn parts(now: &CatalogNow, palette: &Palette, cx: &Context<Self>) -> Div {
        let rows = now.parts.iter().map(|part| {
            div()
                .py(px(S2))
                .border_b_1()
                .border_color(rgb(palette.line))
                .flex()
                .gap(px(S3))
                .child(div().flex_1().min_w_0().child(part.kind.words()))
                .child(
                    div()
                        .flex_none()
                        .tabular()
                        .text_color(rgb(palette.muted))
                        .child(bytes(part.bytes)),
                )
        });
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .pt(px(S2))
                    .pb(px(HAIR))
                    .semibold()
                    .child("What the list is made of"),
            )
            .children(rows)
            .child(
                div()
                    .pt(px(S3))
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .small()
                            .text_color(rgb(palette.muted))
                            .child(
                                "Fewer files and snapshots make it smaller, and queries quicker \
                                 to plan.",
                            ),
                    )
                    .child(
                        Button::new("catalog-upkeep", "See Upkeep")
                            .render(palette)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(LakeEvent::Upkeep))),
                    ),
            )
    }

    fn body(&self, palette: &Palette, cx: &Context<Self>) -> Vec<AnyElement> {
        let failed = self.failed.as_ref().map(|why| {
            div()
                .debug_selector(|| "catalog-failed".to_owned())
                .text_color(rgb(palette.danger))
                .child(format!("The catalog didn\u{2019}t answer: {why}"))
                .into_any_element()
        });
        let Some(now) = &self.read else {
            return vec![failed.unwrap_or_else(|| {
                soon(
                    "reading-catalog",
                    div().text_color(rgb(palette.muted)).child("Reading…"),
                )
                .into_any_element()
            })];
        };
        let trouble = now.server.as_ref().and_then(|s| Self::trouble(s, palette));
        let rest = if now.server.is_some() {
            Self::parts(now, palette, cx)
        } else {
            div().text_color(rgb(palette.muted)).child(
                "The lake is listed in a file, so there is no server to watch and nobody waits \
                 for it. For many people at once, a lake keeps its catalog in PostgreSQL.",
            )
        };
        failed
            .into_iter()
            .chain(trouble.map(IntoElement::into_any_element))
            .chain([
                Self::figures(now, palette).into_any_element(),
                rest.into_any_element(),
            ])
            .collect()
    }
}

impl Render for Listed {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let server = self.read.as_ref().and_then(|now| now.server.as_ref());
        let on = self.place.as_ref().map(|place| &*place.said);
        let said = match (server, on) {
            (Some(server), Some(on)) => format!("PostgreSQL {}, {on}", server.version),
            (Some(server), None) => format!("PostgreSQL {}", server.version),
            (None, on) => on.unwrap_or_default().to_owned(),
        };
        let open = self.place.as_ref().filter(|place| place.server).map(|_| {
            Button::new("catalog-open", "Open in Monitor")
                .render(palette)
                .debug_selector(|| "catalog-open".to_owned())
                .tooltip(tip(
                    "The catalog\u{2019}s database, as a connection of its own",
                    None,
                ))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(LakeEvent::CatalogServer)))
                .into_any_element()
        });
        let refresh = Refresh::new("refresh-catalog", "Read it again")
            .busy(self.reading.is_some())
            .on_click(cx.listener(|view, _, _, cx| view.read_again(cx)))
            .into_any_element();
        page(
            "lake-catalog-page",
            "Catalog",
            said,
            open.into_iter().chain([refresh]).collect(),
            self.body(palette, cx),
            palette,
        )
        .gap(px(S2))
    }
}
