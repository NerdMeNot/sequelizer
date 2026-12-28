//! `SEQUELIZER_DEV_DASHBOARD=<step>;<step>…` walks Dashboards for
//! screenshots, a step each time nothing is being read. For development,
//! never in normal use. The steps: `open:<name>`, `new`, `make:<table>` (one made from it),
//! `start` (what a new one starts from), `name:<name>`, `adding` (the questions beside it),
//! `write` and `ask` (one that isn't there yet),
//! `put:<question>`, `heading`, `text`, `edit`, `pick:<tile>`,
//! `move:<tile>=<x>,<y>,<w>,<h>`, `gear:<tile>`, `swap:<tile>`, `filters`, `filter:<name>`, `add`,
//! `on:<schema.table.column>` (a new filter on it), `date`,
//! `menu:<tile>`, `change:<tile>=<words>` (asked of the answers model), `mark:<tile>=<n>[,<part>]` (a press on its answer),
//! `offer:<group>,<nth>` (what it offers), `value:<filter>`, `set:<filter>=<value>[,<value>…]`, `by:<span>`, `more`,
//! `full` (without the Mac's full screen), `every:<minutes>`,
//! `tab:<name>` (shows that page, or makes it), `undo` and `done`, which writes the store.

use gpui::{Context, Window};
use sequelizer_context::ask::bounds::Bounds;
use sequelizer_engine::dashboard::Board;
use sequelizer_engine::dashboard::grid::{Spot, place};
use sequelizer_engine::question::{Accepts, Step};

use super::edit::What;
use super::present::Full;
use super::{Dashboards, Pop};
use crate::shell::questions::sheet::Value;

pub(super) fn steps() -> Vec<String> {
    let Ok(steps) = crate::switches::var("SEQUELIZER_DEV_DASHBOARD") else {
        return Vec::new();
    };
    steps.split(';').rev().map(str::to_owned).collect()
}

/// `<tile>=<n>,<n>…`.
fn numbers(of: &str) -> Option<(u32, Vec<u16>)> {
    let (tile, rest) = of.split_once('=')?;
    let rest = rest.split(',').map(|n| n.trim().parse().ok());
    Some((tile.parse().ok()?, rest.collect::<Option<_>>()?))
}

impl Dashboards {
    /// Takes the next step, once what came before it is done.
    pub(super) fn dev_step(&mut self, window: &Window, cx: &mut Context<Self>) {
        let reading = self
            .open
            .as_ref()
            .is_some_and(|open| open.reading.is_some())
            || self.making.is_reading();
        let ready = self.loaded && !reading && !self.source.catalog.tables().is_empty();
        if self.dev.is_empty() || !ready {
            return;
        }
        if let Some(step) = self.dev.pop() {
            cx.defer_in(window, move |view, window, cx| {
                let (what, of) = step.split_once(':').unwrap_or((&step, ""));
                view.dev_take(what, of, window, cx);
                cx.notify();
            });
        }
    }

    /// `3=by airline`: says that of the tile, as its box does.
    fn dev_change(&mut self, of: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, said)) = of.split_once('=') else {
            return;
        };
        let Ok(id) = id.parse() else {
            return;
        };
        self.reshape_tile(id, window, cx);
        let pop = self.open.as_ref().and_then(|open| open.pop.as_ref());
        if let Some(Pop::Reshape { words, .. }) = pop {
            words.update(cx, |words, cx| words.dev_say(said, cx));
        }
    }

    pub(in crate::shell) fn dev_take(
        &mut self,
        what: &str,
        of: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tile = of.parse::<u32>().ok();
        match what {
            "open" => self.dev_open(of, cx),
            "new" => self.start_new(None, window, cx),
            "close" => self.open = None,
            "make" => {
                let begins = self.questions.read(cx).begins(usize::MAX, cx);
                if let Some(begin) = begins.iter().find(|begin| *begin.table().table == *of) {
                    self.make(begin, window, cx);
                }
            }
            "name" => {
                let named = |board| Board {
                    name: of.into(),
                    ..board
                };
                self.change(named, None, cx);
                if let Some(edit) = self.edit_mut() {
                    edit.naming = None;
                }
            }
            "adding" => self.toggle_adding(window, cx),
            "write" => self.make_one(false, cx),
            "ask" => self.make_one(true, cx),
            "start" => self.making = super::Making::Picking,
            "put" => {
                let mut all = self.questions.read(cx).all().iter();
                if let Some(id) = all.find(|q| *q.name == *of).map(|q| q.id) {
                    self.put_question(id, window, cx);
                }
            }
            "heading" => self.add(What::Heading, window, cx),
            "text" => self.add(What::Text, window, cx),
            "edit" => self.edit(window, cx),
            "pick" => self.pick(tile, cx),
            "move" => {
                if let Some((id, at)) = numbers(of)
                    && let [x, y, w, h] = at[..]
                {
                    let tab = self.open.as_ref().map_or(0, super::Open::tab);
                    let to = |board: Board| {
                        let placed = place(&board.placed(tab), id, Spot::new(x, y, w, h));
                        board.arranged(&placed)
                    };
                    self.change(to, None, cx);
                }
            }
            "gear" => {
                if let Some(id) = tile {
                    self.open_tile(id, window, cx);
                }
            }
            "swap" => {
                if let Some(id) = tile {
                    self.open_swap(id, window, cx);
                }
            }
            "filters" => self.open_filter(0, window, cx),
            "filter" => self.add_filter(Some(of), Accepts::Text, window, cx),
            "add" => self.open_add(window, cx),
            "on" => self.add_filter_on(of, window, cx),
            "date" => self.add_filter(None, Accepts::Date, window, cx),
            "change" => self.dev_change(of, window, cx),
            "menu" => {
                if let Some(id) = tile {
                    self.dev_pop(Pop::Menu(id));
                }
            }
            "value" => self.pick_value(None, of, window, cx),
            "set" => self.dev_set(of, cx),
            "mark" => {
                if let Some((id, at)) = numbers(of)
                    && let Some(at) = at.first()
                {
                    let part = of.split(',').nth(1).and_then(|part| part.parse().ok());
                    let mark = crate::charts::Pressed::Mark {
                        at: usize::from(*at),
                        part,
                    };
                    self.pressed(id, mark, gpui::point(gpui::px(620.), gpui::px(300.)), cx);
                }
            }
            "offer" => {
                if let Some((group, nth)) = of.split_once(',')
                    && let (Ok(group), Ok(nth)) = (group.parse(), nth.parse())
                {
                    self.take_offer((group, nth), window, cx);
                }
            }
            "by" => self.gather_by(Step::of_word(of), cx),
            "more" => self.dev_pop(Pop::More),
            // Without the Mac's own full screen, which would take over the
            // person's.
            "full" => self.full = Full::InWindow,
            "every" => self.read_every(of.parse().ok(), cx),
            "tab" => self.dev_tab(of, window, cx),
            "undo" => self.undo(window, cx),
            "done" => self.done(cx),
            _ => {}
        }
    }

    fn dev_pop(&mut self, pop: Pop) {
        if let Some(open) = &mut self.open {
            open.pop = Some(pop);
        }
    }

    fn dev_open(&mut self, name: &str, cx: &mut Context<Self>) {
        let found = self.list.iter().find(|d| *d.board.name == *name);
        if let Some(id) = found.map(|d| d.id) {
            self.show(id, cx);
        }
    }

    /// `<filter>=<value>[,<value>…]`, held as if picked over the page.
    fn dev_set(&mut self, of: &str, cx: &mut Context<Self>) {
        let (Some((name, value)), Some(open)) = (of.split_once('='), &mut self.open) else {
            return;
        };
        let mut filters = open.board.filters.iter();
        let day = filters.any(|f| *f.name == *name && f.accepts == Accepts::Date);
        let value = if day {
            Value::One(value.into())
        } else if let Some(range) = Bounds::said(value) {
            Value::Range(range.says().into())
        } else if let Some(part) = value.strip_prefix('~') {
            Value::Holds(part.into())
        } else {
            Value::Many(value.split(',').map(Into::into).collect())
        };
        open.values.set(name, value);
        self.read(cx);
    }
}
