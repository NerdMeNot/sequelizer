//! Looking into an answer: what a press on it offers, shown where the
//! press was, and what is picked opened on a page of its own with the way
//! back. What there is to offer is worked out in `drill.rs`.

use std::rc::Rc;

use gpui::{
    AnyElement, App, ClipboardItem, Context, Div, IntoElement, ParentElement, Pixels, Point,
    SharedString, Styled, Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::question::Step;

use super::column::{Role, Within};
use super::drill::{Asking, Closer, Does, Looked, Offers};
use super::pick::Pop;
use super::reader::MOST_ASKED;
use super::sheet::Extra;
use super::{Answer, Back, Mode, Open, Questions, QuestionsEvent, Read};
use crate::assets::Icon;
use crate::charts::events::MarkEvent;
use crate::charts::{Press, Pressed};
use crate::shell::why::{self, WhyAsked, WhyEvent};
use crate::theme::Palette;
use crate::theme::size::{ICON_SMALL, PAGE, S1, S2, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, icon, menu_panel, menu_row, menu_rule, segmented};
use crate::units;

impl Questions {
    /// What a press on the answer does: offers what can be done with it.
    pub(super) fn press(cx: &Context<Self>) -> Press {
        let view = cx.weak_entity();
        Rc::new(move |pressed, at, _: &mut Window, cx: &mut App| {
            view.update(cx, |view, cx| view.pressed(pressed, at, cx))
                // The window closed meanwhile.
                .ok();
        })
    }

    /// What `pressed` offers on the answer on the page.
    fn offers(&self, pressed: Pressed, cx: &App) -> Option<Offers> {
        let meaning = self.meaning();
        let known = meaning.as_ref().map(|meaning| meaning.read(cx));
        let open = self.open.as_ref()?;
        let Answer::Read(read) = &open.answer else {
            return None;
        };
        let to = self.as_asked()?;
        Looked {
            known: &|name| known?.facts_of(name),
            earlier: to.earlier(),
            to,
            listed: &read.listed,
            drawn: &read.drawn,
        }
        .offers(pressed)
    }

    fn as_asked(&self) -> Option<Asking<'_>> {
        let open = self.open.as_ref()?;
        Some(Asking {
            name: open.name(),
            sheet: &open.sheet,
            source: &self.source,
        })
    }

    pub(super) fn pressed(&mut self, pressed: Pressed, at: Point<Pixels>, cx: &mut Context<Self>) {
        // What is shown may not be what is asked by now.
        let reading = |open: &Open| open.reading.is_some();
        if self.open.as_deref().is_none_or(reading) {
            return;
        }
        let offers = self.offers(pressed, cx);
        if let (Some(open), Some(offers)) = (&mut self.open, offers) {
            open.pop = Some(Pop::Offers(at, offers));
        }
        cx.notify();
    }

    /// Takes the offer at (`group`, `nth`) of the menu open.
    pub(super) fn take_offer(
        &mut self,
        (group, nth): (usize, usize),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let taken = self.open.as_mut().and_then(|open| open.pop.take());
        let Some(Pop::Offers(at, mut offers)) = taken else {
            return;
        };
        let Some(group) = offers.groups.get_mut(group).filter(|g| nth < g.len()) else {
            return;
        };
        match group.swap_remove(nth).does {
            Does::Look(closer) => self.look_into(*closer, None, cx),
            Does::Break(held, said) => {
                let within = Within { held, said, at };
                self.pick_column_within(Role::Broken, Some(within), window, cx);
            }
            Does::Keep(extra) => {
                if let Some(open) = &mut self.open {
                    open.sheet.extras.push(*extra);
                }
                self.run(cx);
            }
            Does::Why(asked) => self.ask_why(*asked, cx),
            Does::Mark(day) => window.dispatch_action(Box::new(MarkEvent::On(day)), cx),
            Does::Sort(sorted) => {
                if let Some(open) = &mut self.open {
                    open.sheet.sorted = sorted;
                }
                self.run(cx);
            }
            Does::Copy(value) => {
                cx.write_to_clipboard(ClipboardItem::new_string(value.into()));
            }
            // A dashboard's alone.
            Does::Filter(..) | Does::Ask(_) | Does::Draw(_) => {}
        }
        cx.notify();
    }

    /// The figure pressed, told apart by a column of the rows it was made
    /// of.
    pub(super) fn broken_by(
        &mut self,
        column: (&str, &str),
        step: Option<Step>,
        within: &Within,
        cx: &mut Context<Self>,
    ) {
        let held = (&within.held, &*within.said);
        let closer = self
            .as_asked()
            .and_then(|asking| asking.broken_by(column, step, held));
        match closer {
            Some(closer) => self.look_into(closer, None, cx),
            None => {
                self.trouble(format!("It can\u{2019}t be told apart by {}.", column.1).into());
            }
        }
    }

    /// Opens an answer looked into on a page of its own: back is the page
    /// it was on, or dashboard `board`.
    pub(in crate::shell) fn look_into(
        &mut self,
        closer: Closer,
        board: Option<(i64, SharedString)>,
        cx: &mut Context<Self>,
    ) {
        // One being changed has no other copy of what was changed.
        if board.is_some() && self.open.as_deref().is_some_and(Open::changing) {
            self.trouble(
                "Finish this question first: Save keeps it, Cancel doesn\u{2019}t.".into(),
            );
            cx.notify();
            return;
        }
        let back = if let Some((id, name)) = board {
            Back::Board(id, name)
        } else {
            let Some(mut open) = self.open.take() else {
                return;
            };
            // Coming back shows what it was left with.
            open.reading = None;
            open.pop = None;
            Back::Answer(open)
        };
        let why = closer.why;
        let open = Open {
            closer: Some((closer.name.into(), back)),
            look_chosen: closer.drawn,
            ..Open::new(closer.sheet, Mode::Asked)
        };
        self.open = Some(Box::new(open));
        self.choosing = None;
        self.run(cx);
        if let Some(why) = why {
            self.ask_why(*why, cx);
        }
    }

    /// Under the chart: what is far from the rest, and the press to say
    /// why.
    pub(super) fn outlier_line(
        open: &Open,
        read: &Read,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<Div> {
        if open.why.is_some() || open.reading.is_some() || !matches!(open.mode, Mode::Asked) {
            return None;
        }
        let (at, said) = read.drawn.outlier()?;
        let view = cx.weak_entity();
        Some(why::outlier_line(
            "why-outlier",
            said,
            palette,
            move |_, cx| {
                view.update(cx, |view, cx| {
                    let offers = view.offers(Pressed::Mark { at, part: Some(0) }, cx);
                    match offers.and_then(Offers::why) {
                        Some(asked) => view.ask_why(asked.against_usual(), cx),
                        None => {
                            view.trouble("There is nothing before it to hold it against.".into());
                        }
                    }
                    cx.notify();
                })
                // The window closed meanwhile.
                .ok();
            },
        ))
    }

    /// Why a figure of the answer changed, under it.
    fn ask_why(&mut self, asked: WhyAsked, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let view = why::open(self.reader.downgrade(), asked, cx);
        let events = cx.subscribe(&view, |view, _, event: &WhyEvent, cx| {
            let Some(open) = &mut view.open else {
                return;
            };
            match event {
                WhyEvent::Close => open.why = None,
                WhyEvent::Pick(only) => {
                    // The question's own copy of the filter.
                    open.sheet.extras.push(Extra::clone(only));
                    view.run(cx);
                }
                WhyEvent::Read(..) => {}
            }
            cx.notify();
        });
        open.why = Some((view, events));
        cx.notify();
    }

    /// Back from an answer looked into to where it was.
    pub(in crate::shell) fn back(&mut self, cx: &mut Context<Self>) {
        let Some((_, back)) = self.open.as_mut().and_then(|open| open.closer.take()) else {
            return;
        };
        self.open = None;
        match back {
            Back::Board(id, _) => cx.emit(QuestionsEvent::Dashboard(id)),
            Back::Answer(mut open) => {
                if let Some(kept) = &open.kept {
                    // Renamed or deleted meanwhile, it is as the list has it.
                    let now = self.list.iter().find(|q| q.id == kept.id);
                    open.kept = now.cloned(); // the page's own copy
                    if open.kept.is_none() {
                        cx.notify();
                        return;
                    }
                }
                self.open = Some(open);
            }
        }
        cx.notify();
    }

    /// Whether an answer looked into is on the page.
    pub(in crate::shell) fn is_looking_into(&self) -> bool {
        self.open.as_ref().is_some_and(|open| open.closer.is_some())
    }

    /// Why a figure of the answer changed, while that is looked into.
    #[cfg(all(test, feature = "server-tests"))]
    pub(in crate::shell) fn why(&self) -> Option<gpui::Entity<why::WhyView>> {
        let (view, _) = self.open.as_ref()?.why.as_ref()?;
        Some(gpui::Entity::clone(view))
    }

    /// The first thing the menu open over the answer offers.
    #[cfg(all(test, feature = "server-tests"))]
    pub(in crate::shell) fn first_offer(&self) -> Option<String> {
        let Some(Pop::Offers(_, offers)) = &self.open.as_ref()?.pop else {
            return None;
        };
        // The test's own copy.
        Some(offers.groups.first()?.first()?.said.clone())
    }

    /// Takes the offer that says `said`; whether there is one.
    #[cfg(all(test, feature = "server-tests"))]
    pub(in crate::shell) fn take_offered(
        &mut self,
        said: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(Pop::Offers(_, offers)) = self.open.as_ref().and_then(|open| open.pop.as_ref())
        else {
            return false;
        };
        let place = offers
            .groups
            .iter()
            .enumerate()
            .find_map(|(group, offers)| {
                let nth = offers.iter().position(|offer| offer.said == said)?;
                Some((group, nth))
            });
        if let Some(place) = place {
            self.take_offer(place, window, cx);
        }
        place.is_some()
    }

    pub(super) fn gather_by(&mut self, step: Step, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        open.sheet.by = Some(step);
        // The columns it was in the order of are others now.
        open.sheet.sorted = None;
        self.run(cx);
    }

    pub(super) fn read_on(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            open.most = MOST_ASKED;
        }
        self.run(cx);
    }

    /// Tile `name` of a dashboard looked into, its answer told apart by a
    /// column picked next.
    pub(in crate::shell) fn break_tile(
        &mut self,
        closer: Closer,
        within: Within,
        board: (i64, SharedString),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.look_into(closer, Some(board), cx);
        if self.is_looking_into() {
            self.pick_column_within(Role::Broken, Some(within), window, cx);
        }
    }

    // ---- Drawing ----

    /// The way back, over the name of an answer looked into.
    pub(super) fn way_back(
        open: &Open,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let (_, back) = open.closer.as_ref()?;
        let to = match back {
            Back::Answer(open) => open.name().to_owned(),
            Back::Board(_, name) => name.to_string(),
        };
        let ink = palette.work_text;
        Some(
            div()
                .flex()
                .px(px(PAGE))
                .pt(px(S4))
                .mb(px(-S2))
                .child(
                    div()
                        .id("closer-back")
                        .debug_selector(|| "closer-back".to_owned())
                        .flex()
                        .items_center()
                        .gap(px(S1))
                        .small()
                        .text_color(rgb(palette.muted))
                        .cursor_pointer()
                        .hover(move |s| s.text_color(rgb(ink)))
                        .child(icon(Icon::ChevronLeft, ICON_SMALL, palette.muted))
                        .child(to)
                        .on_click(cx.listener(|view, _, _, cx| view.back(cx))),
                )
                .into_any_element(),
        )
    }

    /// The stretches of time the answer could be read by, over a chart of
    /// one.
    pub(super) fn step_switch(
        open: &Open,
        read: &Read,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let (now, by_hour) = read.gathered.filter(|_| matches!(open.mode, Mode::Asked))?;
        let steps = Step::ALL
            .into_iter()
            .filter(|step| *step != Step::Hour || by_hour || now == Step::Hour);
        let choices = steps.map(|step| {
            let word = match step {
                Step::Hour => "Hour",
                Step::Day => "Day",
                Step::Week => "Week",
                Step::Month => "Month",
                Step::Quarter => "Quarter",
                Step::Year => "Year",
            };
            (step, word, None)
        });
        Some(segmented(
            palette,
            "step-switch",
            choices,
            now,
            cx,
            |view: &mut Self, step, _, cx| view.gather_by(step, cx),
        ))
    }

    /// Reads past the first rows, where there are more and it may.
    pub(super) fn read_further(
        open: &Open,
        read: &Read,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let may = read.more && open.most < MOST_ASKED && matches!(open.mode, Mode::Asked);
        may.then(|| {
            let said = format!("Read {}", units::grouped(u64::from(MOST_ASKED)));
            Button::new("read-further", said)
                .kind(Kind::Quiet)
                .small()
                .render(palette)
                .debug_selector(|| "read-further".to_owned())
                .on_click(cx.listener(|view, _, _, cx| view.read_on(cx)))
        })
    }
}

/// What was pressed, over what can be done with it: `take` does the offer
/// at a group and place.
pub(in crate::shell) fn offers_panel<V: 'static>(
    offers: &Offers,
    palette: &Palette,
    cx: &Context<V>,
    take: fn(&mut V, (usize, usize), &mut Window, &mut Context<V>),
) -> AnyElement {
    let view = cx.weak_entity();
    let take: Take = Rc::new(move |at, window, cx| {
        view.update(cx, |view, cx| take(view, at, window, cx))
            // The window closed meanwhile.
            .ok();
    });
    offers_menu(offers, palette, &take).into_any_element()
}

/// Does the offer at a group and place.
pub(in crate::shell) type Take = Rc<dyn Fn((usize, usize), &mut Window, &mut App)>;

/// The panel itself, for a view drawn by another.
pub(in crate::shell) fn offers_menu(offers: &Offers, palette: &Palette, take: &Take) -> Div {
    let title = div()
        .px(px(S2))
        .py(px(S1))
        .max_w(px(320.))
        // Words the menu draws are its own.
        .child(div().semibold().truncate().child(offers.title.clone()))
        .children(offers.said.clone().map(|said| {
            div()
                .small()
                .tabular()
                .truncate()
                .text_color(rgb(palette.muted))
                .child(said)
        }));
    menu_panel(palette)
        .occlude()
        .child(title)
        .children(offers.groups.iter().enumerate().map(|(group, some)| {
            div()
                .when(group > 0, |d| d.child(menu_rule(palette)))
                .children(some.iter().enumerate().map(|(nth, offer)| {
                    let take = Rc::clone(take);
                    let id = SharedString::from(format!("offer-{group}-{nth}"));
                    let selector = id.to_string();
                    // The row's own copy of its words.
                    menu_row(id, offer.said.clone(), None, true, palette)
                        .debug_selector(move || selector)
                        .on_click(move |_, window, cx| take((group, nth), window, cx))
                }))
        }))
}
