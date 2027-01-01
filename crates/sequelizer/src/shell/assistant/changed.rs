//! An answer changed on its card: a press on a mark or a value offers what
//! it does on a question's page (the rows behind it, a shorter stretch of
//! time, only that or all but it), and the card then shows that instead.
//! Its SQL is worked out here and read as the person, so no model is
//! asked and nothing is spent; one press goes back. What a follow-up is
//! told is the query as it is now.

use std::rc::Rc;
use std::time::SystemTime;

use gpui::{ClipboardItem, Context, Entity, KeyDownEvent, Pixels, Point, SharedString, Window};
use sequelizer_context::ask::period::Day;
use sequelizer_engine::chart::{Chart, Look};
use sequelizer_engine::question::Asks;
use sequelizer_store::{Actor, Audit, Scope};

use super::ask::view::card_name;
use super::ask::{Asking, Before, Face, Phase, Ran};
use super::own::again;
use super::{Assistant, State};
use crate::charts::events::MarkEvent;
use crate::charts::{Drawn, Pressed};
use crate::editor::Source;
use crate::local::Local;
use crate::shell::questions::drill::{Asking as Asked, Does, Looked, Offer, Offers};
use crate::shell::questions::sheet::{Extra, Sheet};
use crate::shell::questions::today;
use crate::shell::why::{self, WhyAsked, WhyEvent, WhyView};

/// The menu open over an answer: whose, and where it was pressed.
pub(super) struct Open {
    pub turn: u64,
    pub at: Point<Pixels>,
    pub offers: Offers,
}

/// A change made on the card, and the answer as it was before it.
#[derive(Debug, Clone)]
pub(super) struct Turned {
    pub said: Box<str>,
    was: Rc<Was>,
}

/// What a change replaces, to go back to without reading it again.
#[derive(Debug)]
struct Was {
    sql: Option<Box<str>>,
    written: Option<Box<str>>,
    name: Option<Box<str>>,
    ran: Option<Ran>,
    before_ms: Option<u64>,
    summary: String,
    next: Vec<Box<str>>,
    face: Option<Face>,
    kept: Option<(i64, Box<str>)>,
    board: Option<(i64, SharedString)>,
    look: Option<Look>,
    moved_on: bool,
    read_at: Option<SystemTime>,
}

impl Asking {
    /// Puts `sql` in the answer's place, which `said` and `name` say; what
    /// was said of the rows before goes with them.
    fn turn_to(&mut self, sql: Box<str>, written: Box<str>, said: Box<str>, name: Box<str>) {
        let was = Was {
            sql: self.sql.replace(sql),
            written: self.written.replace(written),
            name: self.name.replace(name),
            // The rows stay on the card until the next ones are here.
            ran: self.ran.clone(),
            before_ms: self.was_ms.take(),
            summary: std::mem::take(&mut self.summary),
            next: std::mem::take(&mut self.next),
            face: self.face.take(),
            kept: self.kept.take(),
            board: self.board.take(),
            look: self.look.clone(),
            moved_on: std::mem::take(&mut self.moved_on),
            read_at: self.read_at,
        };
        self.turned.push(Turned {
            said,
            was: Rc::new(was),
        });
        self.whole = None;
        self.why = None;
        self.changed = None;
    }

    /// Back to before the last change.
    fn turn_back(&mut self) {
        let Some(Turned { was, .. }) = self.turned.pop() else {
            return;
        };
        // Another version of the turn may share it.
        let was = Rc::try_unwrap(was).unwrap_or_else(|was| Was {
            sql: was.sql.clone(),
            written: was.written.clone(),
            name: was.name.clone(),
            ran: was.ran.clone(),
            before_ms: was.before_ms,
            summary: was.summary.clone(),
            next: was.next.clone(),
            face: was.face,
            kept: was.kept.clone(),
            board: was.board.clone(),
            look: was.look.clone(),
            moved_on: was.moved_on,
            read_at: was.read_at,
        });
        self.sql = was.sql;
        self.written = was.written;
        self.name = was.name;
        self.ran = was.ran;
        self.was_ms = was.before_ms;
        self.summary = was.summary;
        self.next = was.next;
        self.face = was.face;
        self.kept = was.kept;
        self.board = was.board;
        self.look = was.look;
        self.moved_on = was.moved_on;
        self.read_at = was.read_at;
        self.whole = None;
        self.why = None;
        self.changed = None;
    }

    /// What was said of the answer before it was first changed on its card.
    pub(super) fn said_before(&self) -> Option<&str> {
        let said = &*self.turned.first()?.was.summary;
        (!said.is_empty()).then_some(said)
    }

    /// What was changed on the card, first to last.
    pub(super) fn changes(&self) -> Option<String> {
        let said: Vec<&str> = self.turned.iter().map(|turned| &*turned.said).collect();
        (!said.is_empty()).then(|| said.join(", then "))
    }
}

impl Assistant {
    fn source(&self) -> Source {
        let dialect = self.dialect();
        Source {
            dialect,
            catalog: std::sync::Arc::clone(&self.catalog),
            search_path: vec![dialect.home_schema().into()],
        }
    }

    /// Something on the answer of the turn at `index` was pressed: what it
    /// offers opens there.
    pub(super) fn press_answer(
        &mut self,
        index: usize,
        pressed: Pressed,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let offers = self.offers(index, pressed);
        self.offered = offers
            .zip(self.turns.get(index))
            .map(|(offers, turn)| Open {
                turn: turn.id,
                at,
                offers,
            });
        cx.notify();
    }

    /// The charts the answer at `index` can be drawn as, under the button
    /// that says which one it is.
    pub(super) fn offer_charts(&mut self, index: usize, at: Point<Pixels>, cx: &mut Context<Self>) {
        let turn = self.turns.get(index);
        let asking = turn.and_then(|turn| turn.ask.as_ref());
        let ran = asking.and_then(|asking| Some((asking, asking.ran.as_ref()?)));
        self.offered = ran.zip(turn).map(|((asking, ran), turn)| {
            let charts = ran.charts(asking.look.as_ref()).into_iter();
            let charts = charts.map(|chart| Offer {
                said: chart.name().to_owned(),
                does: Does::Draw(chart),
            });
            Open {
                turn: turn.id,
                at,
                offers: Offers {
                    title: "Show it as".to_owned(),
                    said: None,
                    groups: vec![charts.collect()],
                },
            }
        });
        cx.notify();
    }

    pub(super) fn close_offers(&mut self, cx: &mut Context<Self>) {
        self.offered = None;
        cx.notify();
    }

    /// Esc closes the menu open over an answer, before anything else hears
    /// it.
    pub(super) fn esc_offers(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if self.offered.is_some() && event.keystroke.key == "escape" {
            cx.stop_propagation();
            self.close_offers(cx);
        }
    }

    fn offers(&self, index: usize, pressed: Pressed) -> Option<Offers> {
        let turn = self.turns.get(index)?;
        let asking = turn.ask.as_ref()?;
        let ready = asking.phase == Phase::Done && !matches!(turn.state, State::Working(_));
        let ran = asking.ran.as_ref().filter(|_| ready)?;
        let offers = self.offered_by(index, (asking, ran), pressed)?;
        let name = card_name(&self.turns, index);
        let about = format!("About {} in \u{201c}{name}\u{201d}: ", offers.title);
        let ask = Offer {
            said: "Ask about it\u{2026}".to_owned(),
            does: Does::Ask(about),
        };
        let groups = offers.groups.into_iter().map(|group| {
            // Another column is picked on a question's page, or asked for.
            let here = group
                .into_iter()
                .filter(|offer| !matches!(offer.does, Does::Break(..)));
            here.collect::<Vec<_>>()
        });
        let groups: Vec<Vec<Offer>> = groups
            .filter(|group| !group.is_empty())
            .chain(std::iter::once(vec![ask]))
            .collect();
        Some(Offers { groups, ..offers })
    }

    /// What `pressed` offers on `ran`, the rows of the answer at `index`.
    fn offered_by(
        &self,
        index: usize,
        (asking, ran): (&Asking, &Ran),
        pressed: Pressed,
    ) -> Option<Offers> {
        let source = self.source();
        let (sheet, name) = (sheet_of(asking)?, card_name(&self.turns, index));
        let listed = &ran.listed;
        // Rows alone are pressed by their cells: nothing of it is drawn.
        let plain = || Rc::new(Drawn::of(listed, &sheet.look, None));
        let drawn = ran.drawn.as_ref().map_or_else(plain, Rc::clone);
        let before = ran.before.as_ref();
        let grounds = self.grounds.as_ref();
        let looked = Looked {
            known: &|name| {
                let mut facts = grounds?.facts.iter();
                facts.find(|(of, _)| of == name).map(|(_, facts)| facts)
            },
            earlier: before.map(Before::earlier),
            to: Asked {
                name: &name,
                sheet: &sheet,
                source: &source,
            },
            listed,
            drawn: &drawn,
        };
        looked.offers(pressed)
    }

    /// The change the newest question asks about, in its rows `ran`: the
    /// stretch it named, or the one that day is in.
    pub(super) fn why_of_newest(&self, ran: &Ran) -> Option<WhyAsked> {
        let index = self.turns.len().checked_sub(1)?;
        let asking = self.turns.get(index)?.ask.as_ref()?;
        let asked = asking.asks_why?;
        let day = |cell: Option<&Option<Box<str>>>| Day::said(cell?.as_deref()?.get(..10)?, asked);
        let rows = ran.listed.rows.iter().enumerate();
        let ((_, column), row) = rows
            .flat_map(|(at, row)| {
                (0..row.len()).filter_map(move |column| Some(((day(row.get(column))?, column), at)))
            })
            .filter(|((day, _), _)| *day <= asked)
            .max_by_key(|((day, _), _)| *day)?;
        // The figure beside it: a press on the time itself says less.
        let others = (0..ran.listed.columns.len()).filter(|at| *at != column);
        let figures = others.filter_map(|column| {
            self.offered_by(index, (asking, ran), Pressed::Cell { row, column })
        });
        figures.into_iter().find_map(Offers::why)
    }

    /// The newest question asked why: shown under its rows, read as the
    /// person.
    pub(super) fn answer_why(&mut self, cx: &mut Context<Self>) {
        let ran = self
            .turns
            .last()
            .and_then(|turn| turn.ask.as_ref()?.ran.as_ref());
        let asked = ran.and_then(|ran| self.why_of_newest(ran));
        if let Some((asked, index)) = asked.zip(self.turns.len().checked_sub(1)) {
            self.ask_why(index, asked, cx);
        }
    }

    /// Why the mark at `at` of the answer at `index` is far from the rest.
    pub(super) fn ask_outlier(&mut self, index: usize, at: usize, cx: &mut Context<Self>) {
        let offers = self.offers(index, Pressed::Mark { at, part: Some(0) });
        if let Some(asked) = offers.and_then(Offers::why) {
            self.ask_why(index, asked.against_usual(), cx);
            return;
        }
        // Its query can't be told apart here: a question for the model.
        let turn = self.turns.get(index);
        let drawn = turn.and_then(|turn| turn.ask.as_ref()?.ran.as_ref()?.drawn.as_ref());
        if let Some((_, said)) = drawn.and_then(|drawn| drawn.outlier()) {
            self.compose(&format!("{said} Why?"), cx);
        }
    }

    /// Takes the offer at (`group`, `nth`) of the menu open.
    pub(super) fn take_offer(
        &mut self,
        (group, nth): (usize, usize),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Open {
            turn, mut offers, ..
        }) = self.offered.take()
        else {
            return;
        };
        cx.notify();
        let index = self.turns.iter().position(|known| known.id == turn);
        let group = offers.groups.get_mut(group).filter(|g| nth < g.len());
        let (Some(index), Some(group)) = (index, group) else {
            return;
        };
        let Offer { said, does } = group.swap_remove(nth);
        let sheet = || sheet_of(self.turns.get(index)?.ask.as_ref()?);
        let name = card_name(&self.turns, index);
        let small = said
            .strip_prefix("Leave out ")
            .map_or_else(|| lower(&said), |what| format!("without {what}"));
        let (sheet, said, name) = match does {
            Does::Look(closer) => {
                let said = if said == "See the rows" {
                    format!("the rows of {}", offers.title)
                } else {
                    format!("{}, {small}", offers.title)
                };
                (Some(closer.sheet), said, closer.name)
            }
            Does::Keep(extra) => {
                let sheet = sheet().map(|mut sheet| {
                    sheet.extras.push(*extra);
                    sheet
                });
                let name = format!("{name}, {small}");
                (sheet, small, name)
            }
            Does::Sort(sorted) => {
                let sheet = sheet().map(|mut sheet| {
                    sheet.sorted = sorted;
                    sheet
                });
                (sheet, small, name)
            }
            Does::Copy(value) => {
                cx.write_to_clipboard(ClipboardItem::new_string(value.into()));
                return;
            }
            Does::Ask(about) => {
                self.compose(&about, cx);
                self.focus_handle(cx).focus(window, cx);
                return;
            }
            Does::Why(asked) => {
                self.ask_why(index, *asked, cx);
                return;
            }
            Does::Draw(chart) => {
                self.draw_as(index, chart, cx);
                return;
            }
            Does::Mark(day) => {
                window.dispatch_action(Box::new(MarkEvent::On(day)), cx);
                return;
            }
            Does::Break(..) | Does::Filter(..) => return,
        };
        if let Some(sheet) = sheet {
            self.change_answer(index, &sheet, (&said, &name), cx);
        }
    }

    /// Why a figure of the answer at `index` changed, on its card: read as
    /// the person, with no model asked.
    fn ask_why(&mut self, index: usize, asked: WhyAsked, cx: &mut Context<Self>) {
        let Some(reader) = self.own.clone() else {
            return; // a handle; none until there is a connection
        };
        let view = why::open(reader, asked, cx);
        self.show_why_changed(index, view, cx);
    }

    /// Puts `view` on the card of the answer at `index`, and hears it.
    pub(super) fn show_why_changed(
        &mut self,
        index: usize,
        view: Entity<WhyView>,
        cx: &mut Context<Self>,
    ) {
        let Some(turn) = self.turns.get_mut(index) else {
            return;
        };
        let id = turn.id;
        let Some(asking) = &mut turn.ask else {
            return;
        };
        // It ends with the view, which only the turn holds.
        cx.subscribe(&view, move |assistant, _, event: &WhyEvent, cx| {
            let at = assistant.turns.iter().position(|turn| turn.id == id);
            let Some(index) = at else {
                return;
            };
            match event {
                WhyEvent::Close => {
                    let turn = assistant.turns.get_mut(index);
                    if let Some(asking) = turn.and_then(|turn| turn.ask.as_mut()) {
                        asking.changed = None;
                    }
                }
                WhyEvent::Pick(only) => assistant.only_these(index, only, cx),
                WhyEvent::Read(sql, outcome) => assistant.audit_own(index, sql, outcome, cx),
            }
            cx.notify();
        })
        .detach();
        asking.changed = Some(view);
        cx.notify();
    }

    /// The answer at `index` with only the rows `only` keeps.
    fn only_these(&mut self, index: usize, only: &Extra, cx: &mut Context<Self>) {
        let sheet = self.turns.get(index).and_then(|turn| turn.ask.as_ref());
        let Some(mut sheet) = sheet.and_then(sheet_of) else {
            return;
        };
        let (called, value) = only.said();
        let said = format!("only {} {value}", called.to_lowercase());
        let name = format!("{}, {value}", card_name(&self.turns, index));
        sheet.extras.push(Extra::clone(only)); // the sheet's own
        self.change_answer(index, &sheet, (&said, &name), cx);
    }

    /// Notes what was read for the turn at `index`, as the person, in the
    /// log.
    fn audit_own(&self, index: usize, sql: &str, outcome: &str, cx: &Context<Self>) {
        let (Some(place), Some(turn)) = (&self.place, self.turns.get(index)) else {
            return;
        };
        let (label, database) = (place.label.clone(), place.database.clone()); // the store's own
        let question: Box<str> = turn.asks().into();
        let (sql, outcome): (Box<str>, Box<str>) = (sql.into(), outcome.into());
        cx.global::<Local>().send(move |store| {
            let audit = Audit {
                scope: Scope {
                    connection: &label,
                    database: &database,
                },
                actor: Actor::Person,
                surface: sequelizer_engine::Surface::Converse,
                sql: &sql,
                question: Some(&question),
                approved_by: None,
                outcome: &outcome,
            };
            // The rows were read either way; the log is Sequelizer's own.
            let done = store.audit(&audit);
            store.noted(done);
        });
    }

    /// The answer at `index` is to `sheet` from here on, read as the person.
    fn change_answer(
        &mut self,
        index: usize,
        sheet: &Sheet,
        (said, name): (&str, &str),
        cx: &mut Context<Self>,
    ) {
        let dialect = self.dialect();
        let Ok(sql) = sheet.sql(dialect, today()) else {
            return;
        };
        let Some(turn) = self.turns.get_mut(index) else {
            return;
        };
        let id = turn.id;
        let Some(asking) = &mut turn.ask else {
            return;
        };
        let written = sequelizer_sql::without_values(dialect, &sql);
        asking.turn_to(sql.into(), written.into(), said.into(), name.into());
        // Detached on purpose: it holds the assistant weakly and ends with
        // its one read.
        cx.spawn(async move |this, cx| {
            again(&this, id, cx).await;
            this.update(cx, |assistant, cx| assistant.turned(id, cx))
                // The window closed meanwhile.
                .ok();
        })
        .detach();
        cx.notify();
    }

    /// The changed answer was read, or couldn't be: then it is as it was,
    /// with why.
    fn turned(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.turns.iter().position(|turn| turn.id == id) else {
            return;
        };
        if let Some(asking) = self.turns.get_mut(index).and_then(|t| t.ask.as_mut())
            && let Some(why) = asking.why.take()
        {
            asking.turn_back();
            asking.why = Some(why);
        }
        self.keep_again(index, cx);
        cx.notify();
    }

    /// Undo on the card: the answer before the last change, as it was read.
    pub(super) fn undo_change(&mut self, index: usize, cx: &mut Context<Self>) {
        let asking = self.turns.get_mut(index).and_then(|t| t.ask.as_mut());
        // One being read lands on the answer it was read for.
        let Some(asking) = asking.filter(|asking| asking.phase == Phase::Done) else {
            return;
        };
        asking.turn_back();
        self.keep_again(index, cx);
        cx.notify();
    }
}

#[cfg(all(test, feature = "server-tests"))]
impl Assistant {
    /// The rows on the card of the turn at `index`.
    pub(in crate::shell) fn answered_rows(
        &self,
        index: usize,
    ) -> Vec<sequelizer_engine::chart::Row> {
        let asking = self.turns.get(index).and_then(|turn| turn.ask.as_ref());
        let done = asking.filter(|asking| asking.phase == Phase::Done);
        let ran = done.and_then(|asking| asking.ran.as_ref());
        ran.map_or_else(Vec::new, |ran| ran.listed.rows.clone())
    }

    /// The chart on the card of the turn at `index`.
    pub(in crate::shell) fn drawn(&self, index: usize) -> Option<Chart> {
        let ran = self.turns.get(index)?.ask.as_ref()?.ran.as_ref()?;
        Some(ran.drawn.as_ref()?.chart())
    }

    /// What a follow-up to the turn at `index` is told of it.
    pub(in crate::shell) fn told_of(&self, index: usize) -> String {
        self.carried(index).0
    }

    /// The selector of the open menu's first offer called so.
    pub(in crate::shell) fn offer_called(&self, starts: &str) -> Option<&'static str> {
        const NAMED: [[&str; 4]; 4] = [
            ["offer-0-0", "offer-0-1", "offer-0-2", "offer-0-3"],
            ["offer-1-0", "offer-1-1", "offer-1-2", "offer-1-3"],
            ["offer-2-0", "offer-2-1", "offer-2-2", "offer-2-3"],
            ["offer-3-0", "offer-3-1", "offer-3-2", "offer-3-3"],
        ];
        let groups = self.offered.as_ref()?.offers.groups.iter();
        groups.zip(NAMED).find_map(|(group, names)| {
            let at = group
                .iter()
                .position(|offer| offer.said.starts_with(starts))?;
            names.get(at).copied()
        })
    }
}

/// An answer's query as a question is asked: what a press is worked out
/// from.
fn sheet_of(asking: &Asking) -> Option<Sheet> {
    let asks = Asks {
        sql: asking.sql.clone()?, // changed there, not here
        ..Asks::default()
    };
    let drawn = asking.ran.as_ref().and_then(|ran| ran.drawn.as_ref());
    let chart = drawn.map_or(Chart::Table, |drawn| drawn.chart());
    Some(Sheet::new(asks, Look::of(chart)))
}

/// "Only late" within a sentence.
fn lower(said: &str) -> String {
    let mut letters = said.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_lowercase().chain(letters).collect()
    })
}
