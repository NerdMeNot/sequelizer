//! Dashboards: questions side by side, kept for a database, so all its
//! environments have the same ones. Each is written whole, in one
//! transaction: it is as it was, or as it was made. Never an answer's rows.

use rusqlite::{Row, Transaction, params};
use sequelizer_engine::chart::pivot::Turn;
use sequelizer_engine::chart::{Chart, Look};
use sequelizer_engine::dashboard::grid::Spot;
use sequelizer_engine::dashboard::{Board, Fed, Fills, Shown, Shows, Tab, Tile, least};
use sequelizer_engine::question::{Accepts, Blank};

use crate::{Error, Result, Scope, Store};

/// A dashboard, as it is kept.
#[derive(Debug, Clone, PartialEq)]
pub struct Dashboard {
    pub id: i64,
    pub board: Board,
    /// What its filters may hold, each under a name, by name.
    pub views: Vec<KeptView>,
}

/// What a dashboard's filters hold, under a name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptView {
    pub name: Box<str>,
    /// As the app writes it.
    pub holds: Box<str>,
}

impl Store {
    /// A database's dashboards, by name, each with its tiles.
    pub fn dashboards(&self, scope: Scope<'_>) -> Result<Vec<Dashboard>> {
        let heads = self
            .db
            .prepare(
                "SELECT id, name FROM dashboard WHERE connection = ?1 AND database = ?2
                 ORDER BY name COLLATE NOCASE, id",
            )?
            .query_map(params![scope.connection, scope.database], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<rusqlite::Result<Vec<(i64, Box<str>)>>>()?;
        heads
            .into_iter()
            .map(|(id, name)| {
                let board = Board {
                    name,
                    tabs: self.tabs_of(id)?,
                    tiles: self.tiles_of(id)?,
                    filters: self.filters_of(id)?,
                };
                // A question deleted since took its tile along: the space
                // closes up.
                Ok(Dashboard {
                    id,
                    board: board.mended(),
                    views: self.views_of(id)?,
                })
            })
            .collect()
    }

    fn views_of(&self, id: i64) -> Result<Vec<KeptView>> {
        let mut views = self.db.prepare(
            "SELECT name, holds FROM dashboard_view WHERE dashboard = ?1
             ORDER BY name COLLATE NOCASE",
        )?;
        let views = views.query_map([id], |row| {
            Ok(KeptView {
                name: row.get(0)?,
                holds: row.get(1)?,
            })
        })?;
        Ok(views.collect::<rusqlite::Result<_>>()?)
    }

    /// Keeps `view` of dashboard `id`, in place of the one of its name.
    pub fn keep_view(&mut self, id: i64, view: &KeptView) -> Result<()> {
        self.db.execute(
            "INSERT INTO dashboard_view (dashboard, name, holds) VALUES (?1, ?2, ?3)
             ON CONFLICT (dashboard, name) DO UPDATE SET holds = excluded.holds",
            params![id, view.name, view.holds],
        )?;
        Ok(())
    }

    pub fn forget_view(&mut self, id: i64, name: &str) -> Result<()> {
        self.db.execute(
            "DELETE FROM dashboard_view WHERE dashboard = ?1 AND name = ?2",
            params![id, name],
        )?;
        Ok(())
    }

    fn tabs_of(&self, id: i64) -> Result<Vec<Tab>> {
        Ok(self
            .db
            .prepare("SELECT tab, name FROM dashboard_tab WHERE dashboard = ?1 ORDER BY position")?
            .query_map([id], |row| {
                Ok(Tab {
                    id: row.get(0)?,
                    name: row.get(1)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    fn filters_of(&self, id: i64) -> Result<Vec<Blank>> {
        Ok(self
            .db
            .prepare(
                "SELECT name, called, accepts, source, many, starts FROM dashboard_filter
                 WHERE dashboard = ?1 ORDER BY position",
            )?
            .query_map([id], |row| {
                Ok(Blank {
                    name: row.get(0)?,
                    called: row.get(1)?,
                    accepts: Accepts::of_key(&row.get::<_, String>(2)?).unwrap_or_default(),
                    from: row.get(3)?,
                    many: row.get(4)?,
                    starts: row.get(5)?,
                    may_be_empty: true,
                    changes: true,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    fn tiles_of(&self, id: i64) -> Result<Vec<Tile>> {
        let mut tiles = self
            .db
            .prepare(
                "SELECT tile, tab, x, y, w, h, kind, words, question, name, chart, stands_above,
                        line_at, line_word, before, hide_empty, turn
                 FROM dashboard_tile WHERE dashboard = ?1 ORDER BY tab, y, x, tile",
            )?
            .query_map([id], tile)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut fills = self.db.prepare(
            "SELECT tile, filter, blank, onto FROM dashboard_fills WHERE dashboard = ?1",
        )?;
        let mut rows = fills.query([id])?;
        while let Some(row) = rows.next()? {
            if let Some(shown) = shown_in(&mut tiles, row.get(0)?) {
                let named: Option<Box<str>> = row.get(2)?;
                let onto: String = row.get(3)?;
                shown.fills.push(Fills {
                    filter: row.get(1)?,
                    onto: named.map(|name| match onto.as_str() {
                        "column" => Fed::Column(name),
                        "until" => Fed::Until(name),
                        _ => Fed::Blank(name),
                    }),
                });
            }
        }
        let mut values = self.db.prepare(
            "SELECT tile, blank, value FROM dashboard_value WHERE dashboard = ?1
             ORDER BY tile, blank, position",
        )?;
        let mut rows = values.query([id])?;
        while let Some(row) = rows.next()? {
            let Some(shown) = shown_in(&mut tiles, row.get(0)?) else {
                continue;
            };
            let blank: Box<str> = row.get(1)?;
            match shown.values.last_mut().filter(|(name, _)| *name == blank) {
                Some((_, values)) => values.push(row.get(2)?),
                None => shown.values.push((blank, vec![row.get(2)?])),
            }
        }
        Ok(tiles)
    }

    /// Keeps a new dashboard. Returns its id.
    pub fn add_dashboard(&mut self, scope: Scope<'_>, board: &Board) -> Result<i64> {
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO dashboard (connection, database, name) VALUES (?1, ?2, ?3)",
            params![scope.connection, scope.database, named(&board.name)?],
        )?;
        let id = tx.last_insert_rowid();
        write(&tx, id, board)?;
        tx.commit()?;
        Ok(id)
    }

    /// Makes dashboard `id` as `board` has it. Returns whether it was there.
    pub fn save_dashboard(&mut self, id: i64, board: &Board) -> Result<bool> {
        let tx = self.db.transaction()?;
        let found = tx.execute(
            "UPDATE dashboard SET name = ?2 WHERE id = ?1",
            params![id, named(&board.name)?],
        )?;
        if found == 0 {
            return Ok(false);
        }
        tx.execute("DELETE FROM dashboard_tile WHERE dashboard = ?1", [id])?;
        tx.execute("DELETE FROM dashboard_tab WHERE dashboard = ?1", [id])?;
        tx.execute("DELETE FROM dashboard_filter WHERE dashboard = ?1", [id])?;
        write(&tx, id, board)?;
        tx.commit()?;
        Ok(true)
    }

    /// Deletes dashboard `id`; its questions stay. Returns whether it was
    /// there.
    pub fn forget_dashboard(&self, id: i64) -> Result<bool> {
        let gone = self
            .db
            .execute("DELETE FROM dashboard WHERE id = ?1", [id])?;
        Ok(gone > 0)
    }
}

fn named(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() {
        return Err(Error::Unreadable("a dashboard without a name".into()));
    }
    Ok(name)
}

fn shown_in(tiles: &mut [Tile], id: u32) -> Option<&mut Shown> {
    let tile = tiles.iter_mut().find(|tile| tile.id == id)?;
    match &mut tile.shows {
        Shows::Question(shown) => Some(shown),
        Shows::Heading(_) | Shows::Text(_) => None,
    }
}

fn tile(row: &Row<'_>) -> rusqlite::Result<Tile> {
    let question: Option<i64> = row.get("question")?;
    let chart: Option<String> = row.get("chart")?;
    // A chart a newer build added is a table here.
    let chart = chart.map(|key| Chart::of_key(&key).unwrap_or_default());
    let shows = match question {
        Some(question) => {
            let line_at: Option<f64> = row.get("line_at")?;
            let word: Box<str> = row.get("line_word")?;
            let look = match chart {
                Some(chart) => Some(Look {
                    chart,
                    stands_above: row.get("stands_above")?,
                    line: line_at.map(|at| (at, word)),
                    before: row.get("before")?,
                    turn: Turn::of_text(&row.get::<_, String>("turn")?),
                }),
                None => None,
            };
            Shows::Question(Box::new(Shown {
                name: row.get("name")?,
                look,
                hide_empty: row.get("hide_empty")?,
                ..Shown::of(question)
            }))
        }
        None if row.get::<_, String>("kind")? == "heading" => Shows::Heading(row.get("words")?),
        None => Shows::Text(row.get("words")?),
    };
    let spot = Spot::new(row.get("x")?, row.get("y")?, row.get("w")?, row.get("h")?);
    let least = least(&shows, chart.unwrap_or(Chart::Figure));
    Ok(Tile {
        id: row.get("tile")?,
        tab: row.get("tab")?,
        spot: spot.within(least),
        shows,
    })
}

fn write(tx: &Transaction<'_>, id: i64, board: &Board) -> Result<()> {
    let mut filters = tx.prepare(
        "INSERT INTO dashboard_filter
             (dashboard, position, name, called, accepts, source, many, starts)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?;
    for (filter, position) in board.filters.iter().zip(0_i64..) {
        filters.execute(params![
            id,
            position,
            filter.name,
            filter.called,
            filter.accepts.key(),
            filter.from,
            filter.many,
            filter.starts,
        ])?;
    }
    let mut tabs = tx.prepare(
        "INSERT INTO dashboard_tab (dashboard, tab, position, name) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for (tab, position) in board.tabs.iter().zip(0_i64..) {
        tabs.execute(params![id, tab.id, position, tab.name])?;
    }
    board
        .tiles
        .iter()
        .try_for_each(|tile| write_tile(tx, id, tile))
}

fn write_tile(tx: &Transaction<'_>, id: i64, tile: &Tile) -> Result<()> {
    let Spot { x, y, w, h } = tile.spot;
    let (kind, words, shown) = match &tile.shows {
        Shows::Heading(words) => ("heading", &**words, None),
        Shows::Text(words) => ("text", &**words, None),
        Shows::Question(shown) => ("question", "", Some(&**shown)),
    };
    let look = shown.and_then(|shown| shown.look.as_ref());
    let line = look.and_then(|look| look.line.as_ref());
    let kept = tx.execute(
        // A question deleted while the dashboard was being changed takes
        // its tile along.
        "INSERT INTO dashboard_tile (dashboard, tile, x, y, w, h, kind, words, question, name,
                                     chart, stands_above, line_at, line_word, before, hide_empty,
                                     tab, turn)
         SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18
         WHERE ?9 IS NULL OR EXISTS (SELECT 1 FROM question WHERE id = ?9)",
        params![
            id,
            tile.id,
            x,
            y,
            w,
            h,
            kind,
            words,
            shown.map(|shown| shown.question),
            shown.and_then(|shown| shown.name.as_deref()),
            look.map(|look| look.chart.key()),
            look.and_then(|look| look.stands_above),
            line.map(|(at, _)| *at),
            line.map_or("", |(_, word)| word),
            look.is_some_and(|look| look.before),
            shown.is_some_and(|shown| shown.hide_empty),
            tile.tab,
            look.map_or_else(String::new, |look| look.turn.as_text()),
        ],
    )?;
    let Some(shown) = shown.filter(|_| kept > 0) else {
        return Ok(());
    };
    for fills in &shown.fills {
        let (named, onto) = match &fills.onto {
            None => (None, "blank"),
            Some(Fed::Blank(name)) => (Some(name), "blank"),
            Some(Fed::Column(name)) => (Some(name), "column"),
            Some(Fed::Until(name)) => (Some(name), "until"),
        };
        tx.prepare(
            "INSERT INTO dashboard_fills (dashboard, tile, filter, blank, onto)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?
        .execute(params![id, tile.id, fills.filter, named, onto])?;
    }
    for (blank, values) in &shown.values {
        for (value, position) in values.iter().zip(0_i64..) {
            tx.prepare(
                "INSERT INTO dashboard_value (dashboard, tile, blank, position, value)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?
            .execute(params![id, tile.id, blank, position, value])?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::question::Asks;

    use super::*;
    use crate::NewQuestion;

    const HERE: Scope<'_> = Scope {
        connection: "database:1",
        database: "",
    };

    fn asked(store: &mut Store, name: &str) -> i64 {
        let new = NewQuestion {
            name: name.into(),
            asks: Asks {
                sql: "SELECT 1".into(),
                ..Asks::default()
            },
            ..NewQuestion::default()
        };
        store.save_question(HERE, &new).unwrap()
    }

    /// A dashboard with one of everything.
    fn returns(store: &mut Store) -> Board {
        let (week, reasons) = (asked(store, "Per week"), asked(store, "Reasons"));
        let shown = Shown {
            name: Some("Refunds, weekly".into()),
            look: Some(Look {
                stands_above: Some(60.),
                line: Some((42., "usual".into())),
                before: true,
                turn: Turn::of_text("largest"),
                ..Look::of(Chart::Columns)
            }),
            hide_empty: true,
            values: vec![
                ("country".into(), vec!["DE".into()]),
                ("reason".into(), vec!["late".into(), "damaged".into()]),
            ],
            ..Shown::of(week)
                .filling("carrier", None)
                .filling("since", Some(Fed::Blank("paid_from".into())))
                .filling("state", Some(Fed::Column("sales.orders.state".into())))
                .filling("until", Some(Fed::Until("sales.orders.at".into())))
        };
        let since = Blank {
            accepts: Accepts::Date,
            starts: "30 days ago".into(),
            may_be_empty: true,
            ..Blank::named("since")
        };
        Board {
            filters: vec![since],
            ..Board::named("Returns")
                .with(0, Shows::Question(Box::new(shown)), Chart::Columns)
                .with(
                    0,
                    Shows::Question(Box::new(Shown::of(reasons))),
                    Chart::Bars,
                )
                .with(0, Shows::Heading("Why".into()), Chart::Table)
                .with(0, Shows::Text("Tests are left out.".into()), Chart::Table)
        }
    }

    #[test]
    fn a_dashboard_comes_back_as_it_was_kept() {
        let mut store = Store::open_in_memory().unwrap();
        let board = returns(&mut store);
        let id = store.add_dashboard(HERE, &board).unwrap();
        let kept = store.dashboards(HERE).unwrap();
        let [one] = kept.as_slice() else {
            panic!("one dashboard");
        };
        assert_eq!((one.id, &one.board), (id, &board));
        let elsewhere = Scope {
            connection: "database:2",
            database: "",
        };
        assert_eq!(store.dashboards(elsewhere).unwrap(), []);

        let fewer = one.board.clone().without(1);
        assert!(store.save_dashboard(id, &fewer).unwrap());
        assert_eq!(store.dashboards(HERE).unwrap()[0].board, fewer);

        let view = |holds: &str| KeptView {
            name: "West".into(),
            holds: holds.into(),
        };
        store.keep_view(id, &view("a\tone\t1")).unwrap();
        store.keep_view(id, &view("a\tone\t2")).unwrap();
        let views = |store: &Store| store.dashboards(HERE).unwrap().remove(0).views;
        assert_eq!(views(&store), [view("a\tone\t2")]);
        store.forget_view(id, "West").unwrap();
        assert_eq!(views(&store), []);
        store.keep_view(id, &view("")).unwrap();
        assert!(store.forget_dashboard(id).unwrap());
        assert!(!store.save_dashboard(id, &fewer).unwrap());
        assert_eq!(store.questions(HERE).unwrap().len(), 2, "they stay");
    }

    #[test]
    fn a_question_deleted_takes_its_tiles_and_the_space_closes() {
        let mut store = Store::open_in_memory().unwrap();
        let board = returns(&mut store);
        let id = store.add_dashboard(HERE, &board).unwrap();
        for question in board.questions() {
            store.forget_question(question).unwrap();
        }
        let left = store.dashboards(HERE).unwrap().remove(0).board;
        assert_eq!(left.tiles.len(), 2);
        assert_eq!(left.tiles[0].spot.y, 0);
        // Changed by someone who still saw them: those tiles aren't kept.
        assert!(store.save_dashboard(id, &board).unwrap());
        assert_eq!(store.dashboards(HERE).unwrap()[0].board, left);
    }

    #[test]
    fn pages_are_kept_in_order_with_their_tiles() {
        let mut store = Store::open_in_memory().unwrap();
        let (board, second) = returns(&mut store).with_tab();
        let board = board
            .tab_named(second, "Costs")
            .tab_moved(second, false)
            .with(second, Shows::Text("Per week".into()), Chart::Table);
        let id = store.add_dashboard(HERE, &board).unwrap();
        let kept = store.dashboards(HERE).unwrap().remove(0).board;
        assert_eq!(kept.tabs, board.tabs);
        assert_eq!((kept.on(second).count(), kept.tiles.len()), (1, 5));

        let one = kept.without_tab(second);
        assert!(store.save_dashboard(id, &one).unwrap());
        assert_eq!(store.dashboards(HERE).unwrap()[0].board, one);
    }

    #[test]
    fn a_dashboard_needs_a_name() {
        let mut store = Store::open_in_memory().unwrap();
        assert!(store.add_dashboard(HERE, &Board::named("  ")).is_err());
        assert_eq!(store.dashboards(HERE).unwrap(), []);
    }
}
