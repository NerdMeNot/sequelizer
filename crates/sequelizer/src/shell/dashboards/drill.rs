//! A press on a tile's answer: what `questions/drill.rs` offers on any
//! answer, but for what only a page of its own can do, and the
//! dashboard's own filters set to what was pressed. An answer looked into
//! opens in Questions, with the way back here.

use std::rc::Rc;

use gpui::{App, ClipboardItem, Context, Pixels, Point, SharedString, Window};
use sequelizer_engine::question::{Accepts, Blank};

use super::hears::same_as;
use super::{Answer, Dashboards, DashboardsEvent, LookedInto, Open, Pop};
use crate::charts::events::MarkEvent;
use crate::charts::{Press, Pressed};
use crate::shell::questions::column::Within;
use crate::shell::questions::drill::{Asking, Closer, Does, Looked, Offer, Offers, short};
use crate::shell::questions::sheet::Value;

impl Dashboards {
    /// What a press on tile `tile`'s answer does, once it is arranged.
    pub(super) fn press(open: &Open, tile: u32, cx: &Context<Self>) -> Option<Press> {
        if open.edit.is_some() || open.id.is_none() {
            return None;
        }
        let view = cx.weak_entity();
        Some(Rc::new(move |pressed, at, _: &mut Window, cx: &mut App| {
            view.update(cx, |view, cx| view.pressed(tile, pressed, at, cx))
                // The window closed meanwhile.
                .ok();
        }))
    }

    pub(super) fn pressed(
        &mut self,
        tile: u32,
        pressed: Pressed,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let offers = self.offers(tile, pressed, cx);
        if let (Some(open), Some(offers)) = (&mut self.open, offers) {
            open.pop = Some(Pop::Offers(tile, at, offers));
        }
        cx.notify();
    }

    fn offers(&self, tile: u32, pressed: Pressed, cx: &App) -> Option<Offers> {
        let open = self.open.as_ref()?;
        let shown = open.board.tile(tile)?.shown()?;
        let answer = open.answer(tile)?;
        let Answer::Read(read) = &answer.answer else {
            return None;
        };
        // Another filter's value is on its way: what is shown isn't what
        // is asked any more.
        let asked = self.asked_by(open, shown, cx)?.ok();
        if answer.asked.is_none() || asked != answer.asked {
            return None;
        }
        let sheet = self.sheet_of((&open.board, &open.values, open.by), shown, cx)?;
        let name = self.name_of(shown, cx);
        let to = Asking {
            name: &name,
            sheet: &sheet,
            source: &self.source,
        };
        let meaning = self.questions.read(cx).meaning();
        let known = meaning.as_ref().map(|meaning| meaning.read(cx));
        let looked = Looked {
            known: &|name| known?.facts_of(name),
            earlier: to.earlier(),
            to,
            listed: &read.listed,
            drawn: &read.drawn,
        };
        let values = looked.values(pressed);
        let over = open.board.filters.iter().filter_map(|filter| {
            let (_, value) = values
                .iter()
                .find(|(columns, _)| self.holds_one_of(filter, columns))?;
            Some(filtering(filter, value, &open.values.of(filter)))
        });
        let over: Vec<Offer> = over.collect();
        let offers = looked.offers(pressed);
        let groups = offers.iter().flat_map(|offers| &offers.groups);
        let rest = groups.map(|group| {
            // A tile keeps its order: the question's own is on its page.
            let kept = group.iter().filter(|o| !matches!(o.does, Does::Sort(_)));
            kept.cloned().collect() // the menu's own
        });
        let groups: Vec<Vec<Offer>> = std::iter::once(over)
            .chain(rest)
            .filter(|group: &Vec<Offer>| !group.is_empty())
            .collect();
        groups.first()?;
        offers.map(|offers| Offers { groups, ..offers })
    }

    /// Whether what `filter` holds is a value of one of `columns`: the
    /// column its list is from, else the column of its name.
    fn holds_one_of(&self, filter: &Blank, columns: &[String]) -> bool {
        match (&filter.from, filter.accepts) {
            (Some(from), _) => {
                let same = same_as(&self.source.catalog, from);
                let mut columns = columns.iter();
                columns.any(|column| **column == **from || same.as_ref() == Some(column))
            }
            (None, Accepts::Text | Accepts::Number) => columns
                .first()
                .and_then(|column| column.rsplit('.').next())
                .is_some_and(|column| *column == *filter.name),
            (None, Accepts::Date | Accepts::List) => false,
        }
    }

    /// Takes the offer at (`group`, `nth`) of the menu open.
    pub(super) fn take_offer(
        &mut self,
        (group, nth): (usize, usize),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &mut self.open else {
            return;
        };
        let Some(Pop::Offers(tile, at, mut offers)) = open.pop.take() else {
            return;
        };
        cx.notify();
        let Some(group) = offers.groups.get_mut(group).filter(|g| nth < g.len()) else {
            return;
        };
        match group.swap_remove(nth).does {
            Does::Look(closer) => self.look_into(*closer, None, cx),
            Does::Break(held, said) => {
                if let Some(closer) = self.whole(tile, cx) {
                    self.look_into(closer, Some(Within { held, said, at }), cx);
                }
            }
            Does::Keep(extra) => {
                if let Some(mut closer) = self.whole(tile, cx) {
                    closer.sheet.extras.push(*extra);
                    self.look_into(closer, None, cx);
                }
            }
            Does::Why(asked) => {
                if let Some(closer) = self.whole(tile, cx) {
                    let why = Some(asked);
                    self.look_into(Closer { why, ..closer }, None, cx);
                }
            }
            Does::Mark(day) => window.dispatch_action(Box::new(MarkEvent::On(day)), cx),
            Does::Copy(value) => {
                cx.write_to_clipboard(ClipboardItem::new_string(value.into()));
            }
            Does::Filter(name, value) => {
                if let Some(open) = &mut self.open {
                    let filter = open.board.filters.iter().find(|f| f.name == name);
                    let value = match (value, filter.map(|f| f.accepts)) {
                        (None, _) => Value::Any,
                        (Some(value), Some(Accepts::List)) => Value::Many(vec![value]),
                        (Some(value), _) => Value::One(value),
                    };
                    open.values.set(&name, value);
                }
                self.read(cx);
            }
            Does::Sort(_) | Does::Ask(_) => {}
        }
    }

    /// Tile `tile`'s question as it is asked here.
    fn whole(&self, tile: u32, cx: &App) -> Option<Closer> {
        let open = self.open.as_ref()?;
        let shown = open.board.tile(tile)?.shown()?;
        Some(Closer {
            name: self.name_of(shown, cx),
            sheet: self.sheet_of((&open.board, &open.values, open.by), shown, cx)?,
            drawn: true,
            why: None,
        })
    }

    fn look_into(&self, closer: Closer, within: Option<Within>, cx: &mut Context<Self>) {
        let Some((id, open)) = self.open.as_ref().and_then(|open| Some((open.id?, open))) else {
            return;
        };
        let name = SharedString::from(open.board.name.to_string());
        cx.emit(DashboardsEvent::Look(Box::new(LookedInto {
            closer,
            within,
            board: (id, name),
        })));
    }
}

/// The offer that has `filter` hold `value`, or let everything through
/// again where it does.
fn filtering(filter: &Blank, value: &str, now: &Value) -> Offer {
    let said = short(value);
    let already = match now {
        Value::One(one) => **one == *value,
        Value::Many(many) => matches!(many.as_slice(), [one] if **one == *value),
        _ => false,
    };
    let (said, value) = if already {
        (format!("Stop filtering by {said}"), None)
    } else {
        (
            format!("Filter the dashboard by {said}"),
            Some(value.into()),
        )
    };
    // The offer's own copy of the filter's name.
    Offer {
        said,
        does: Does::Filter(filter.name.clone(), value),
    }
}
