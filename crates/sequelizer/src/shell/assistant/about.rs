//! What a question is about, beside the tables added to it: a query, a
//! question the person saved, or a dashboard's tile. It is picked over the
//! question box, goes with the next question, and from then on stands over
//! that question as a small card that leads back to where it is from.

use std::rc::Rc;

use gpui::{Context, Div, SharedString, WeakEntity, div, prelude::*, px, rgb};

use sequelizer_sql::blanks::Filled;
use sequelizer_store::{AboutFrom, ThreadAbout};

use super::{Assistant, AssistantEvent, Turn};
use crate::assets::Icon;
use crate::shell::dashboards::errand::MadeFor;
use crate::theme::Palette;
use crate::theme::size::{ICON, RADIUS_LARGE, S2, S3};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, icon};

/// The most of a query's text that goes with a question.
const SQL_CHARS: usize = 4_000;

/// Where a query asked about is from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// The query tab of this number, while it is open; a finding of
    /// Optimise has none.
    Query(Option<u32>),
    /// The question with this id.
    Question(i64),
    Tile(OnBoard),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnBoard {
    pub board: i64,
    pub tile: u32,
    /// The dashboard's name.
    pub on: SharedString,
    /// The dates its filters hold it to: "since 22 Oct 2026".
    pub since: Option<SharedString>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct About {
    pub name: SharedString,
    pub from: Origin,
    /// As it was run, its filters filled in.
    pub sql: Box<str>,
    /// Where a question's filters are in it, so they may go back.
    pub places: Option<Rc<[Filled]>>,
}

/// Where an answer about a tile goes on its dashboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Onto {
    Instead,
    Beside,
}

impl About {
    /// Nothing where there is no SQL to be about.
    pub fn new(name: impl Into<SharedString>, from: Origin, sql: &str) -> Option<Self> {
        let sql = sql.trim();
        let end = sql
            .char_indices()
            .nth(SQL_CHARS)
            .map_or(sql.len(), |(at, _)| at);
        (!sql.is_empty()).then(|| Self {
            name: name.into(),
            from,
            sql: sql.get(..end).unwrap_or(sql).into(),
            places: None,
        })
    }

    pub fn with_places(self, places: Option<Rc<[Filled]>>) -> Self {
        Self { places, ..self }
    }

    /// As the store keeps it with its question.
    pub(super) fn kept(&self) -> ThreadAbout {
        let from = match &self.from {
            Origin::Query(_) => AboutFrom::Query,
            Origin::Question(id) => AboutFrom::Question(*id),
            Origin::Tile(tile) => AboutFrom::Tile {
                board: tile.board,
                tile: tile.tile,
                on: (*tile.on).into(),
                since: tile.since.as_deref().map(Into::into),
            },
        };
        ThreadAbout {
            name: (*self.name).into(),
            sql: self.sql.clone(), // the store's own copy
            from,
        }
    }

    pub(super) fn from_kept(kept: ThreadAbout) -> Self {
        let from = match kept.from {
            AboutFrom::Query => Origin::Query(None),
            AboutFrom::Question(id) => Origin::Question(id),
            AboutFrom::Tile {
                board,
                tile,
                on,
                since,
            } => Origin::Tile(OnBoard {
                board,
                tile,
                on: String::from(on).into(),
                since: since.map(|since| String::from(since).into()),
            }),
        };
        Self {
            name: String::from(kept.name).into(),
            from,
            sql: kept.sql,
            places: None,
        }
    }

    pub(super) const fn mark(&self) -> Icon {
        match self.from {
            Origin::Query(_) => Icon::Code,
            Origin::Question(_) => Icon::Question,
            Origin::Tile(_) => Icon::Overview,
        }
    }

    /// Under its name: "Tile on Returns, since 22 Oct 2026".
    fn said(&self) -> String {
        match &self.from {
            Origin::Query(_) => "A query".to_owned(),
            Origin::Question(_) => "A question you saved".to_owned(),
            Origin::Tile(OnBoard { on, since, .. }) => since.as_ref().map_or_else(
                || format!("Tile on {on}"),
                |since| format!("Tile on {on}, {since}"),
            ),
        }
    }

    /// What the model is told of it; its SQL only where query text may be
    /// sent.
    pub(super) fn told(&self, query_text: bool) -> String {
        let kind = match self.from {
            Origin::Query(_) => "the query",
            Origin::Question(_) => "the saved question",
            Origin::Tile(_) => "the dashboard tile",
        };
        let said = format!("{kind} \u{201c}{}\u{201d}", self.name);
        sequelizer_context::ask::about_query(&said, query_text.then_some(&*self.sql))
    }
}

impl Assistant {
    /// What the next question is about, while it is being written.
    pub const fn about_next(&self) -> Option<&Rc<About>> {
        self.about.as_ref()
    }

    /// The dashboard the conversation is for: its answers go there in one
    /// press.
    pub(in crate::shell) const fn made_for(&self) -> Option<&(MadeFor, SharedString)> {
        self.made_for.as_ref()
    }

    pub(in crate::shell) fn set_made_for(
        &mut self,
        made_for: Option<(MadeFor, SharedString)>,
        cx: &mut Context<Self>,
    ) {
        self.made_for = made_for;
        cx.notify();
    }

    pub fn set_about(&mut self, about: Option<About>, cx: &mut Context<Self>) {
        self.about = about.map(Rc::new);
        cx.notify();
    }

    /// What the turn at `index` is about: said with it, or with the
    /// nearest question before it that said so.
    pub(super) fn about_at(&self, index: usize) -> Option<&Rc<About>> {
        let turns: &[Turn] = self.turns.get(..=index).unwrap_or_default();
        turns.iter().rev().find_map(|turn| turn.about.as_ref())
    }

    /// What the turn with this id is about.
    pub fn about_of(&self, id: u64) -> Option<&Rc<About>> {
        self.about_at(self.turns.iter().position(|turn| turn.id == id)?)
    }

    /// The tile the answer of the turn with this id could take the place
    /// of.
    pub fn tile_of(&self, id: u64) -> Option<&OnBoard> {
        self.tile_at(self.turns.iter().position(|turn| turn.id == id)?)
    }

    pub(super) fn tile_at(&self, index: usize) -> Option<&OnBoard> {
        match &self.about_at(index)?.from {
            Origin::Tile(tile) => Some(tile),
            Origin::Query(_) | Origin::Question(_) => None,
        }
    }
}

/// Over a question: what it is about, and the way there.
pub(super) fn card(
    this: &WeakEntity<Assistant>,
    turn: u64,
    about: &Rc<About>,
    palette: &Palette,
) -> Div {
    let (this, opened) = (WeakEntity::clone(this), Rc::clone(about));
    div()
        .self_end()
        .max_w(px(420.))
        .min_w(px(300.))
        .debug_selector(move || format!("about-{turn}"))
        .pl(px(S3))
        .pr(px(S2))
        .py(px(S2))
        .flex()
        .items_center()
        .gap(px(S3))
        .rounded(px(RADIUS_LARGE))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.work))
        .child(icon(about.mark(), ICON, palette.muted))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .medium()
                        .truncate()
                        // A cheap shared string.
                        .child(about.name.clone()),
                )
                .child(
                    div()
                        .small()
                        .truncate()
                        .text_color(rgb(palette.muted))
                        .child(about.said()),
                ),
        )
        .child(
            Button::new(("about-open", turn), "Open")
                .kind(Kind::Quiet)
                .icon(Icon::Out)
                .render(palette)
                .debug_selector(move || format!("about-open-{turn}"))
                .on_click(move |_, _, cx| {
                    this.update(cx, |_, cx| {
                        cx.emit(AssistantEvent::Open(Rc::clone(&opened)));
                    })
                    // The window closed meanwhile.
                    .ok();
                }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_says_where_a_query_is_from_and_the_model_only_what_may_go() {
        let tile = |since: Option<&'static str>| {
            Origin::Tile(OnBoard {
                board: 1,
                tile: 2,
                on: "Returns".into(),
                since: since.map(Into::into),
            })
        };
        let about = |from| About::new("Reasons for a refund", from, " SELECT 1; ").unwrap();
        assert_eq!(
            about(tile(Some("since 22 Oct 2026"))).said(),
            "Tile on Returns, since 22 Oct 2026"
        );
        assert_eq!(about(tile(None)).said(), "Tile on Returns");
        let told = about(Origin::Question(3)).told(true);
        assert!(told.contains("the saved question “Reasons for a refund”"));
        assert!(told.contains("SELECT 1;"));
        assert!(!about(Origin::Query(None)).told(false).contains("SELECT"));
        assert!(About::new("Empty", Origin::Query(None), " \n ").is_none());
        let long = About::new("Long", Origin::Query(None), &"é".repeat(5_000)).unwrap();
        assert_eq!(long.sql.chars().count(), SQL_CHARS);
    }
}
