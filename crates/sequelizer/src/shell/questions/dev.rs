//! `SEQUELIZER_DEV_QUESTION=<step>;<step>…` walks Questions' pages for
//! screenshots, a step each time nothing is being read. For development,
//! never in normal use. The steps: `open:<name>`, `new`, `tables`,
//! `table:<schema.table>`, `write:<sql>`, `only`, `show`, `each`, `extra`
//! (a column picker), `join`, `pick:<column>` (in it), `common:<value>` (its
//! value), `apply`, `ask`, `step:<span>`, `sum:<key>`, `value:<name>`,
//! `set:<name>=<value>`, `blank:<name>`, `done`, `look`, `chart:<key>`,
//! `home`, `keep-extras`, `versions`, `edit`, `sql`, `save`, `boards`
//! (Add to dashboard), `mark:<n>[,<part>]`, `cell:<row>,<column>` and
//! `head:<column>` (a press on the answer), `offer:<group>,<nth>` (what it
//! offers), `change:<words>` (Change…, asked of the answers model), `by:<span>`, `back`, `further` (more rows) and `keep:<name>[/<folder>]`, which
//! keeps what is open without the box (it writes the store).

use gpui::{Context, Window};
use sequelizer_context::Name;
use sequelizer_engine::chart::pivot::Turn;
use sequelizer_engine::chart::{Chart, Look};
use sequelizer_engine::question::{CameFrom, Step, Sum};
use sequelizer_store::NewQuestion;

use super::column::Role;
use super::pick::Pop;
use super::sheet::Value;
use super::{Choosing, Questions};
use crate::charts::Pressed;

pub(super) fn steps() -> Vec<String> {
    let Ok(steps) = crate::switches::var("SEQUELIZER_DEV_QUESTION") else {
        return Vec::new();
    };
    steps.split(';').rev().map(str::to_owned).collect()
}

impl Questions {
    /// Takes the next step, once what came before it is done.
    pub(super) fn dev_step(&mut self, window: &Window, cx: &mut Context<Self>) {
        let reading = self.open.as_ref().is_some_and(|open| {
            let changing = matches!(open.pop, Some(Pop::Reshape { .. }));
            open.reading.is_some() || open.is_unread() || changing
        });
        if self.dev.is_empty() || !self.loaded || reading || self.source.catalog.tables().is_empty()
        {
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

    pub(in crate::shell) fn dev_take(
        &mut self,
        what: &str,
        of: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match what {
            "open" => {
                let id = self.list.iter().find(|q| *q.name == *of).map(|q| q.id);
                if let Some(id) = id {
                    self.show(id, cx);
                }
            }
            "change" => {
                self.reshape(window, cx);
                let pop = self.open.as_ref().and_then(|open| open.pop.as_ref());
                if let Some(Pop::Reshape { words, .. }) = pop {
                    words.update(cx, |words, cx| words.dev_say(of, cx));
                }
            }
            "new" => self.choosing = Some(Choosing::How),
            "tables" => self.choose_table(window, cx),
            "table" => {
                let (schema, table) = of.split_once('.').unwrap_or(("public", of));
                self.build_from(&Name::new(schema, table), window, cx);
            }
            "write" => {
                self.write_new("", window, cx);
                self.dev_type(of, cx);
            }
            "only" => self.pick_column(Role::Only, window, cx),
            "show" => self.pick_column(Role::Show, window, cx),
            "each" => self.pick_column(Role::Each, window, cx),
            "extra" => self.pick_column(Role::Extra, window, cx),
            "boards" => {
                if let Some(open) = &mut self.open {
                    open.pop = Some(Pop::Boards);
                }
            }
            "join" => {
                if let Some(open) = &mut self.open {
                    open.pop = Some(Pop::Join);
                }
            }
            "pick" | "common" | "apply" | "ask" | "step" | "sum" => {
                let step = Step::of_word(of);
                let sum = Sum::of_key(of);
                self.dev_column(what, of, (step, sum), window, cx);
            }
            "value" => self.pick_value(of, window, cx),
            "set" => {
                if let (Some((name, value)), Some(open)) = (of.split_once('='), &mut self.open) {
                    open.sheet.set_value(name, Value::Many(vec![value.into()]));
                }
                self.run(cx);
            }
            "blank" => self.open_blank(of, window, cx),
            "done" => self.keep_blank(cx),
            "look" => self.open_look(cx),
            "chart" => {
                if let (Some(chart), Some(open)) = (Chart::of_key(of), &self.open) {
                    let look = Look {
                        chart,
                        ..open.sheet.look.clone() // changed, then kept
                    };
                    self.redraw(look, cx);
                }
            }
            // As it is kept: `turn:largest`, `turn:shaded`, `turn:across <column>`.
            "turn" => {
                if let Some(open) = &self.open {
                    let look = open.sheet.look.clone(); // changed, then kept
                    let turn = format!("{}\n{of}", look.turn.as_text());
                    let turn = Turn::of_text(&turn);
                    self.redraw(Look { turn, ..look }, cx);
                }
            }
            // In the store's own order: list the pages kept so far.
            "home" => self.show_shelf(super::Shelf::All, cx),
            "keep-extras" => self.keep_extras(cx),
            "versions" => self.open_versions(cx),
            "edit" => self.edit(window, cx),
            "sql" => self.start_writing(window, cx),
            "save" => self.save(cx),
            "keep" => self.dev_keep(of, cx),
            "mark" | "cell" | "head" | "offer" => self.dev_press(what, of, window, cx),
            "by" => {
                if let Some(step) = Step::of_word(of) {
                    self.gather_by(step, cx);
                }
            }
            "back" => self.back(cx),
            "further" => self.read_on(cx),
            _ => {}
        }
    }

    fn dev_press(&mut self, what: &str, of: &str, window: &mut Window, cx: &mut Context<Self>) {
        let numbers: Vec<usize> = of.split(',').filter_map(|n| n.parse().ok()).collect();
        let pressed = match (what, numbers.as_slice()) {
            ("mark", [at]) => Pressed::Mark {
                at: *at,
                part: None,
            },
            ("mark", [at, part]) => Pressed::Mark {
                at: *at,
                part: Some(*part),
            },
            ("cell", [row, column]) => Pressed::Cell {
                row: *row,
                column: *column,
            },
            ("head", [column]) => Pressed::Head(*column),
            ("offer", [group, nth]) => return self.take_offer((*group, *nth), window, cx),
            _ => return,
        };
        self.pressed(pressed, gpui::point(gpui::px(620.), gpui::px(420.)), cx);
    }

    fn dev_keep(&self, of: &str, cx: &Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        let (name, folder) = of.split_once('/').unwrap_or((of, ""));
        let new = NewQuestion {
            folder: folder.into(),
            ..open.new_question(name.to_owned(), CameFrom::Questions)
        };
        self.save_new(
            new,
            |view, saved, cx| {
                if let Ok(id) = saved {
                    view.show(id, cx);
                }
            },
            cx,
        );
    }
}
