//! A dashboard: questions side by side, with a few filters that fill in
//! theirs. A plain value: every change gives a new one, so undoing is
//! going back to the one before. Nothing here holds an answer.

pub mod grid;
#[cfg(test)]
mod tests;

use crate::chart::{Chart, Look};
use crate::question::{Accepts, Blank};
use grid::{Placed, Spot};

/// A dashboard as it is kept.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Board {
    pub name: Box<str>,
    /// Its pages, in order: none, or more than one.
    pub tabs: Vec<Tab>,
    pub tiles: Vec<Tile>,
    /// Its own filters, each a blank its tiles' questions share.
    pub filters: Vec<Blank>,
}

/// A page of a dashboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tab {
    pub id: u32,
    pub name: Box<str>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tile {
    /// Its own on this dashboard, never used again once it is taken off.
    pub id: u32,
    /// The page it is on; 0 where the dashboard has none.
    pub tab: u32,
    pub spot: Spot,
    pub shows: Shows,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Shows {
    Heading(Box<str>),
    Text(Box<str>),
    Question(Box<Shown>),
}

/// A question on a dashboard, and what is this tile's alone.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Shown {
    pub question: i64,
    /// Its name here, where it isn't the question's.
    pub name: Option<Box<str>>,
    /// How it is drawn here, where it isn't as the question is.
    pub look: Option<Look>,
    /// With no rows it isn't shown, and the space closes up.
    pub hide_empty: bool,
    /// What a person said a filter fills in here; the others are matched.
    pub fills: Vec<Fills>,
    /// The values its own filters hold here, where not their start.
    pub values: Vec<(Box<str>, Vec<Box<str>>)>,
}

/// What a person said the dashboard's filter `filter` does on a tile;
/// `None` for nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fills {
    pub filter: Box<str>,
    pub onto: Option<Fed>,
}

/// Where a filter's value goes on a tile. A column is a whole
/// `schema.table.column`, whatever the question calls its table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fed {
    /// This blank of its question.
    Blank(Box<str>),
    /// Its rows are held to the value here, or from that day on.
    Column(Box<str>),
    /// Its rows are held to that day and before.
    Until(Box<str>),
}

impl Shown {
    #[must_use]
    pub fn of(question: i64) -> Self {
        Self {
            question,
            ..Self::default()
        }
    }

    /// The blank of `blanks` that `filter` fills in here: the one picked,
    /// else the one of its name that takes the same.
    #[must_use]
    pub fn filled<'a>(&self, filter: &Blank, blanks: &'a [Blank]) -> Option<&'a Blank> {
        let name = match self.told(&filter.name) {
            Some(Some(Fed::Blank(name))) => name,
            Some(_) => return None,
            None => &filter.name,
        };
        blanks
            .iter()
            .find(|blank| blank.name == *name && blank.changes && suits(filter, blank))
    }

    /// What a person said `filter` does here, if they did.
    #[must_use]
    pub fn told(&self, filter: &str) -> Option<Option<&Fed>> {
        let mut fills = self.fills.iter();
        let told = fills.find(|fills| *fills.filter == *filter)?;
        Some(told.onto.as_ref())
    }

    /// This tile with `filter` going `onto` that, or nothing.
    #[must_use]
    pub fn filling(mut self, filter: &str, onto: Option<Fed>) -> Self {
        self.fills.retain(|fills| *fills.filter != *filter);
        self.fills.push(Fills {
            filter: filter.into(),
            onto,
        });
        self
    }
}

/// Whether what `filter` holds can stand in `blank`.
#[must_use]
pub fn suits(filter: &Blank, blank: &Blank) -> bool {
    match (filter.accepts, blank.accepts) {
        // A date goes only where a date does; a number is text too.
        (Accepts::Date, other) | (other, Accepts::Date) => other == Accepts::Date,
        (Accepts::List, Accepts::List) => blank.many || !filter.many,
        (Accepts::List, Accepts::Text | Accepts::Number) => !filter.many,
        (Accepts::Text, Accepts::Number) => false,
        (Accepts::Text | Accepts::Number, _) => true,
    }
}

/// The least a tile takes, in columns and rows.
#[must_use]
pub const fn least(shows: &Shows, chart: Chart) -> (u16, u16) {
    match (shows, chart) {
        (Shows::Heading(_) | Shows::Text(_), _) => (2, 1),
        (Shows::Question(_), Chart::Figure | Chart::Goal) => (2, 2),
        (Shows::Question(_), Chart::Table | Chart::Pivot) => (3, 3),
        (Shows::Question(_), _) => (3, 4),
    }
}

/// What a tile takes when it is put on.
#[must_use]
pub const fn starts_at(shows: &Shows, chart: Chart) -> (u16, u16) {
    match (shows, chart) {
        (Shows::Heading(_), _) => (grid::COLUMNS, 1),
        (Shows::Text(_), _) => (6, 2),
        (Shows::Question(_), Chart::Figure | Chart::Goal) => (3, 2),
        (Shows::Question(_), _) => (6, 5),
    }
}

impl Board {
    #[must_use]
    pub fn named(name: &str) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn tile(&self, id: u32) -> Option<&Tile> {
        self.tiles.iter().find(|tile| tile.id == id)
    }

    /// Where each tile of page `tab` sits.
    #[must_use]
    pub fn placed(&self, tab: u32) -> Vec<Placed> {
        self.on(tab).map(|t| (t.id, t.spot)).collect()
    }

    /// The tiles of page `tab`.
    pub fn on(&self, tab: u32) -> impl Iterator<Item = &Tile> {
        self.tiles.iter().filter(move |tile| tile.tab == tab)
    }

    /// The page to show where `wanted` was asked for: the first where that
    /// one is gone, and 0 where it has no pages.
    #[must_use]
    pub fn page(&self, wanted: u32) -> u32 {
        let there = self.tabs.iter().find(|tab| tab.id == wanted);
        there.or_else(|| self.tabs.first()).map_or(0, |tab| tab.id)
    }

    /// Sound again after something was lost from it: each tile on a page
    /// that is there, and no space left open.
    #[must_use]
    pub fn mended(mut self) -> Self {
        if self.tabs.len() == 1 {
            self.tabs.clear();
        }
        let pages: Vec<(u32, u32)> = self
            .tiles
            .iter()
            .map(|t| (t.id, self.page(t.tab)))
            .collect();
        for (tile, (_, page)) in self.tiles.iter_mut().zip(pages) {
            tile.tab = page;
        }
        self.settled()
    }

    /// Every page with its gaps closed.
    fn settled(self) -> Self {
        let pages: Vec<u32> = if self.tabs.is_empty() {
            vec![0]
        } else {
            self.tabs.iter().map(|tab| tab.id).collect()
        };
        pages.into_iter().fold(self, |board, page| {
            let placed = grid::settle(&board.placed(page));
            board.arranged(&placed)
        })
    }

    /// With a page more, at the end, and its id. The first page made
    /// brings one for what is on the dashboard already.
    #[must_use]
    pub fn with_tab(mut self) -> (Self, u32) {
        let mut next = self.tabs.iter().map(|tab| tab.id).max().unwrap_or(0) + 1;
        if self.tabs.is_empty() {
            self.tabs.push(Tab {
                id: next,
                name: "Tab 1".into(),
            });
            for tile in &mut self.tiles {
                tile.tab = next;
            }
            next += 1;
        }
        let name = format!("Tab {}", self.tabs.len() + 1).into();
        self.tabs.push(Tab { id: next, name });
        (self, next)
    }

    /// Without page `id` and what is on it. With one left there are none:
    /// what was on that one is the dashboard.
    #[must_use]
    pub fn without_tab(mut self, id: u32) -> Self {
        self.tabs.retain(|tab| tab.id != id);
        self.tiles.retain(|tile| tile.tab != id);
        self.mended()
    }

    #[must_use]
    pub fn tab_named(mut self, id: u32, name: &str) -> Self {
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) {
            tab.name = name.into();
        }
        self
    }

    /// With page `id` one place earlier, or later.
    #[must_use]
    pub fn tab_moved(mut self, id: u32, later: bool) -> Self {
        let at = self.tabs.iter().position(|tab| tab.id == id);
        let to = at.and_then(|at| {
            if later {
                Some(at + 1)
            } else {
                at.checked_sub(1)
            }
        });
        if let (Some(at), Some(to)) = (at, to.filter(|to| *to < self.tabs.len())) {
            self.tabs.swap(at, to);
        }
        self
    }

    /// With tile `id` on page `tab`, in the first place it fits.
    #[must_use]
    pub fn on_tab(mut self, id: u32, tab: u32) -> Self {
        let there = self.placed(tab);
        let known = self.tabs.iter().any(|known| known.id == tab);
        if let Some(tile) = self.tiles.iter_mut().find(|t| t.id == id && t.tab != tab)
            && known
        {
            tile.spot = grid::free(&there, (tile.spot.w, tile.spot.h));
            tile.tab = tab;
        }
        self.settled()
    }

    /// The questions on it, each once.
    #[must_use]
    pub fn questions(&self) -> Vec<i64> {
        let mut ids: Vec<i64> = self
            .tiles
            .iter()
            .filter_map(|tile| Some(tile.shown()?.question))
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// The first tile that shows question `id`.
    #[must_use]
    pub fn tile_of(&self, id: i64) -> Option<u32> {
        let shows = |tile: &&Tile| tile.shown().is_some_and(|shown| shown.question == id);
        self.tiles.iter().find(shows).map(|tile| tile.id)
    }

    /// The id the next tile gets.
    #[must_use]
    pub fn next_id(&self) -> u32 {
        self.tiles.iter().map(|t| t.id).max().unwrap_or(0) + 1
    }

    /// Its tiles where `placed` has them; one it doesn't name stays.
    #[must_use]
    pub fn arranged(mut self, placed: &[Placed]) -> Self {
        for tile in &mut self.tiles {
            if let Some((_, spot)) = placed.iter().find(|(id, _)| *id == tile.id) {
                tile.spot = *spot;
            }
        }
        self
    }

    /// With a tile more on page `tab`, in the first place it fits.
    #[must_use]
    pub fn with(mut self, tab: u32, shows: Shows, chart: Chart) -> Self {
        let tab = self.page(tab);
        let spot = grid::free(&self.placed(tab), starts_at(&shows, chart));
        let id = self.next_id();
        self.tiles.push(Tile {
            id,
            tab,
            spot,
            shows,
        });
        self
    }

    /// With question `question` in the place of tile `id`'s, answering the
    /// same filters; where that tile is gone, in the first place it fits on
    /// the first page.
    #[must_use]
    pub fn instead(self, id: u32, question: i64, chart: Chart) -> Self {
        if self.tile(id).and_then(Tile::shown).is_none() {
            return self.with(0, Shows::Question(Box::new(Shown::of(question))), chart);
        }
        self.changing(id, |shown| Shown {
            fills: shown.fills,
            hide_empty: shown.hide_empty,
            ..Shown::of(question)
        })
    }

    /// With question `question` next to tile `id`: at its right, else at
    /// its left, else under it. What is in the way moves down.
    #[must_use]
    pub fn beside(mut self, id: u32, question: i64, chart: Chart) -> Self {
        let shows = Shows::Question(Box::new(Shown::of(question)));
        let Some((tab, by)) = self.tile(id).map(|tile| (tile.tab, tile.spot)) else {
            return self.with(0, shows, chart);
        };
        let (w, h) = starts_at(&shows, chart);
        let right = by.x + by.w;
        let spot = if right + w <= grid::COLUMNS {
            Spot::new(right, by.y, w, h)
        } else if let Some(left) = by.x.checked_sub(w) {
            Spot::new(left, by.y, w, h)
        } else {
            Spot::new(by.x.min(grid::COLUMNS - w), by.foot(), w, h)
        };
        let new = self.next_id();
        let there = self.placed(tab);
        self.tiles.push(Tile {
            id: new,
            tab,
            spot,
            shows,
        });
        let placed = grid::place(&there, new, spot);
        self.arranged(&placed)
    }

    /// Without tile `id`; the space closes up.
    #[must_use]
    pub fn without(mut self, id: u32) -> Self {
        self.tiles.retain(|tile| tile.id != id);
        self.settled()
    }

    /// With tile `id`'s question as `change` makes it.
    #[must_use]
    pub fn changing(mut self, id: u32, change: impl FnOnce(Shown) -> Shown) -> Self {
        if let Some(tile) = self.tiles.iter_mut().find(|tile| tile.id == id)
            && let Shows::Question(shown) = &mut tile.shows
        {
            **shown = change(std::mem::take(&mut **shown));
        }
        self
    }

    /// With tile `id`'s words, where it is words.
    #[must_use]
    pub fn saying(mut self, id: u32, words: &str) -> Self {
        if let Some(tile) = self.tiles.iter_mut().find(|tile| tile.id == id)
            && let Shows::Heading(said) | Shows::Text(said) = &mut tile.shows
        {
            *said = words.into();
        }
        self
    }

    /// Without its filter `name`, or anything said of it on a tile.
    #[must_use]
    pub fn without_filter(mut self, name: &str) -> Self {
        self.filters.retain(|filter| *filter.name != *name);
        for tile in &mut self.tiles {
            if let Shows::Question(shown) = &mut tile.shows {
                shown.fills.retain(|fills| *fills.filter != *name);
            }
        }
        self
    }
}

impl Tile {
    /// The question it shows; `None` for words.
    #[must_use]
    pub fn shown(&self) -> Option<&Shown> {
        match &self.shows {
            Shows::Question(shown) => Some(shown),
            Shows::Heading(_) | Shows::Text(_) => None,
        }
    }
}
