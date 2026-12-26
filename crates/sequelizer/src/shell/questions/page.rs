//! A question on its page: its name and what it answers, its filters as
//! pills, the answer drawn, and beside it what it is made of. The parts
//! making one shares are here too: the head, the chart's switch, and
//! what stands where the answer goes.

use gpui::{
    AnyElement, Context, Div, Focusable as _, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::chart::{Chart, Look};
use sequelizer_engine::question::{Blank, CameFrom};
use sequelizer_sql::reshape::Reshaped;

use super::column::Role;
use super::drill::first_said;
use super::pick::Pop;
use super::reader::{MOST_ASKED, OFFLINE};
use super::sheet::Value;
use super::{Answer, Mode, Open, Questions, QuestionsEvent, Read, Side, today};
use crate::assets::Icon;
use crate::charts::{self, Ways};
use crate::motion::{Refresh, soon};
use crate::shell::assistant::about::{About, Origin};
use crate::shell::dashboards::hears::{self, Heard};
use crate::shell::dashboards::put::{board_row, new_row, tiles};
use crate::shell::reshape::{Changed, Reshape, ReshapeBox, say_there, suits};
use crate::theme::Palette;
use crate::theme::size::{CONTROL, ICON, ICON_SMALL, PAGE, RADIUS, S1, S2, S3, S4, S6};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, icon, icon_button, segmented, tip};
use crate::units;

/// The panel beside the answer.
pub(super) const SIDE: f32 = 264.;
/// A chart's height on its page.
const CHART: f32 = 360.;

/// A page's name over what it is, with what can be done at the right.
pub(super) fn head(title: String, said: String, palette: &Palette) -> Div {
    div()
        .flex_none()
        .px(px(PAGE))
        .pt(px(S4))
        .pb(px(S3))
        .flex()
        .items_center()
        .gap(px(S2))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(div().heading().truncate().child(title))
                // Nothing said leaves the name alone, in the middle.
                .when(!said.is_empty(), |d| {
                    d.child(div().truncate().text_color(rgb(palette.muted)).child(said))
                }),
        )
}

impl Questions {
    pub(super) fn question_page(
        &self,
        open: &Open,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let page = div().size_full().flex().flex_col();
        match &open.mode {
            Mode::Asked => page
                .child(self.asked_head(open, window, palette, cx))
                .children(self.pop(
                    |pop| match pop {
                        Pop::Offers(..) => true,
                        Pop::Column(pick) => pick.role() == Role::Broken,
                        _ => false,
                    },
                    window,
                    palette,
                    cx,
                ))
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .child(
                            div()
                                .id("answer")
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                // Rows scroll themselves, under their names.
                                .when(
                                    !open.lists_rows(),
                                    StatefulInteractiveElement::overflow_y_scroll,
                                )
                                .px(px(PAGE))
                                .pt(px(S4))
                                .flex()
                                .flex_col()
                                .child(self.answer(open, true, palette, cx)),
                        )
                        .children(self.side(open, palette, cx)),
                ),
            Mode::Building => page.child(self.build_page(open, window, palette, cx)),
            Mode::Writing { editor, .. } => page.child(self.write_page(open, editor, palette, cx)),
        }
        .into_any_element()
    }

    /// The name and what it answers; under them its filters.
    fn asked_head(
        &self,
        open: &Open,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let answers = open.kept.as_ref().map(|kept| kept.answers.to_string());
        let answers = answers.unwrap_or_default();
        let name = open.name().to_owned();
        let pills = open
            .sheet
            .asks
            .blanks
            .iter()
            .filter(|blank| blank.changes)
            .map(|blank| self.pill(open, blank, window, palette, cx));
        let looks = matches!(open.side, Side::Look(_));
        div()
            .flex_none()
            .border_b_1()
            .border_color(rgb(palette.border))
            .children(Self::way_back(open, palette, cx))
            .child(self.asked_buttons(head(name, answers, palette), looks, window, palette, cx))
            .child(
                div()
                    .px(px(PAGE))
                    .pb(px(S3))
                    .flex()
                    .items_start()
                    .gap(px(S2))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .gap(px(S2))
                            .children(pills)
                            .children(Self::extras(open, palette, cx))
                            .child(self.adder(
                                "add-extra",
                                "Filter",
                                Role::Extra,
                                window,
                                palette,
                                cx,
                            ))
                            .children(self.changer(open, window, palette, cx)),
                    )
                    .child(
                        Refresh::new("question-refresh", "Ask it again")
                            .busy(open.reading.is_some())
                            .on_click(cx.listener(|view, _, _, cx| view.run(cx))),
                    ),
            )
            .children(Self::for_now(open, palette, cx))
            .children(trouble(open, palette))
            .into_any_element()
    }

    /// What can be done with the question, at its head's right.
    fn asked_buttons(
        &self,
        head: Div,
        looks: bool,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        // An answer looked into isn't a question yet: there is nothing to
        // edit, or to put on a dashboard.
        let kept = self.shown().is_some();
        head.when(self.ai_on(cx) && !looks, |d| {
            d.child(
                button("question-ask", "Ask about it", Icon::Chat, palette)
                    .on_click(cx.listener(|view, _, _, cx| view.ask_about(cx))),
            )
        })
        .when(!looks, |d| {
            d.child(
                button("question-query", "Open in Query", Icon::Code, palette)
                    .debug_selector(|| "question-query".to_owned())
                    .on_click(cx.listener(|view, _, _, cx| view.open_in_query(cx))),
            )
        })
        .when(!looks && !kept, |d| {
            d.child(
                Button::new("closer-save", "Save as question")
                    .kind(Kind::Primary)
                    .render(palette)
                    .debug_selector(|| "closer-save".to_owned())
                    .on_click(cx.listener(|view, _, _, cx| view.save_as_new(cx))),
            )
        })
        .when(!looks && kept, |d| {
            let there = self.put_there_button(palette, cx);
            // The one come from is a press away; the others behind a mark.
            let others = there.as_ref().map_or_else(
                || button("question-put", "Add to dashboard", Icon::Overview, palette),
                |_| {
                    icon_button("question-put", Icon::Overview, palette.muted, palette)
                        .tooltip(tip("Add to another dashboard", None))
                },
            );
            d.children(there)
                .child(
                    div()
                        .relative()
                        .child(
                            others
                                .debug_selector(|| "question-put".to_owned())
                                .on_click(cx.listener(|view, _, _, cx| {
                                    if let Some(open) = &mut view.open {
                                        open.pop = Some(Pop::Boards);
                                    }
                                    cx.notify();
                                })),
                        )
                        .children(self.pop(|pop| matches!(pop, Pop::Boards), window, palette, cx)),
                )
                .child(
                    button("question-edit", "Edit", Icon::Edit, palette)
                        .on_click(cx.listener(|view, _, window, cx| view.edit(window, cx))),
                )
                .child(
                    div()
                        .relative()
                        .child(
                            icon_button("question-more", Icon::More, palette.muted, palette)
                                .tooltip(tip("More", None))
                                .on_click(cx.listener(|view, _, _, cx| {
                                    if let Some(open) = &mut view.open {
                                        open.pop = Some(Pop::More);
                                    }
                                    cx.notify();
                                })),
                        )
                        .children(self.pop(|pop| matches!(pop, Pop::More), window, palette, cx)),
                )
        })
        .when(looks, |d| {
            d.child(
                Button::new("look-done", "Done")
                    .kind(Kind::Primary)
                    .render(palette)
                    .on_click(cx.listener(|view, _, _, cx| view.facts(cx))),
            )
        })
    }

    /// "Put on Flights", for a question reached from there that isn't on it.
    fn put_there_button(&self, palette: &Palette, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let (question, made_for) = (self.shown()?, self.from?);
        let dashboards = self.dashboards.as_ref()?.upgrade()?;
        let dashboards = dashboards.read(cx);
        let name = dashboards
            .name_for(made_for)
            .filter(|_| !dashboards.is_on(question, made_for))?;
        Some(
            Button::new("question-there", format!("Put on {name}"))
                .kind(Kind::Primary)
                .icon(Icon::Plus)
                .render(palette)
                .debug_selector(|| "question-there".to_owned())
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(QuestionsEvent::PutThere(question, made_for));
                })),
        )
    }

    /// "Add to dashboard": those there are, and one of its own.
    pub(super) fn boards_panel(&self, palette: &Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let question = self.shown()?;
        let dashboards = self.dashboards.as_ref()?.upgrade()?;
        let dashboards = dashboards.read(cx);
        let on: Vec<i64> = dashboards.with_question(question).map(|d| d.id).collect();
        let put = move |to: Option<i64>| {
            cx.listener(move |view: &mut Self, _: &gpui::ClickEvent, _, cx| {
                view.close_pop(cx);
                cx.emit(QuestionsEvent::Put(question, to));
            })
        };
        let rows = dashboards.all().iter().map(|dashboard| {
            if on.contains(&dashboard.id) {
                return board_row(dashboard, "On it".to_owned(), palette);
            }
            board_row(dashboard, tiles(dashboard), palette)
                .cursor_pointer()
                .hover(|s| s.bg(rgb(palette.hover)))
                .on_click(put(Some(dashboard.id)))
        });
        Some(
            crate::ui::menu_panel(palette)
                .occlude()
                .w(px(280.))
                .mt(px(S1))
                .child(
                    div()
                        .px(px(S2))
                        .py(px(S1))
                        .semibold()
                        .child("Add to a dashboard"),
                )
                .child(
                    div()
                        .id("put-boards")
                        .max_h(px(260.))
                        .overflow_y_scroll()
                        .children(rows),
                )
                .child(new_row(palette).on_click(put(None)))
                .into_any_element(),
        )
    }

    /// The dashboards it is on, each with the filters it hears there.
    fn on_dashboards(&self, open: &Open, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let question = open.kept.as_ref()?.id;
        let asks = &open.sheet.asks;
        let dashboards = self.dashboards.as_ref()?.upgrade()?;
        let mut rows = dashboards
            .read(cx)
            .with_question(question)
            .map(|dashboard| {
                let board = &dashboard.board;
                let shown = board.tiles.iter().filter_map(|tile| tile.shown());
                let shown = shown.filter(|shown| shown.question == question);
                let mut heard: Vec<String> = shown
                    .flat_map(|shown| {
                        let filters = board.filters.iter();
                        filters.filter_map(|filter| hears::heard(filter, shown, asks, &self.source))
                    })
                    .map(|heard| match heard {
                        Heard::Blank(blank) => blank.called.to_string(),
                        Heard::Column(_) => heard.said(),
                    })
                    .collect();
                heard.dedup();
                let said = if heard.is_empty() {
                    String::new()
                } else {
                    format!("filtered by {}", heard.join(", "))
                };
                let id = dashboard.id;
                board_row(dashboard, said, palette)
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(palette.hover_side)))
                    .on_click(
                        cx.listener(move |_, _, _, cx| cx.emit(QuestionsEvent::Dashboard(id))),
                    )
            })
            .peekable();
        rows.peek()?;
        Some(section("On dashboards", palette).children(rows))
    }

    /// The filters added for now, each let go of with a press.
    fn extras(open: &Open, palette: &Palette, cx: &Context<Self>) -> Vec<AnyElement> {
        let extras = open.sheet.extras.iter().enumerate();
        extras
            .map(|(at, extra)| {
                let (called, value) = extra.said();
                pill_ground(("extra", at), palette)
                    .bg(rgb(palette.chip))
                    .border_color(rgb(palette.chip))
                    .text_color(rgb(palette.chip_text))
                    .child(called)
                    .child(div().medium().child(value))
                    .child(icon(Icon::Close, ICON_SMALL, palette.chip_text))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if let Some(open) = &mut view.open
                            && at < open.sheet.extras.len()
                        {
                            open.sheet.extras.remove(at);
                        }
                        view.run(cx);
                    }))
                    .into_any_element()
            })
            .collect()
    }

    /// "Change…": the answer changed in words, where it stands.
    fn changer(
        &self,
        open: &Open,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement> {
        // One looked into isn't a question yet: it is asked about instead.
        open.kept.as_ref().filter(|_| self.ai_on(cx))?;
        Some(
            div()
                .relative()
                .child(
                    Button::new("question-change", "Change\u{2026}")
                        .kind(Kind::Quiet)
                        .icon(Icon::Chat)
                        .render(palette)
                        .debug_selector(|| "question-change".to_owned())
                        .on_click(cx.listener(|view, _, window, cx| view.reshape(window, cx))),
                )
                .children(self.pop(
                    |pop| matches!(pop, Pop::Reshape { .. }),
                    window,
                    palette,
                    cx,
                )),
        )
    }

    /// Opens the box an answer is changed in.
    pub(super) fn reshape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let source = self.source.clone(); // the catalog is shared
        let assistant = self.assistant();
        let Some(open) = &mut self.open else {
            return;
        };
        if open.is_unread() {
            return;
        }
        // The box's own copy: the page goes on with this one.
        let sheet = open.sheet.clone();
        let suits = match &open.answer {
            Answer::Read(read) => suits(&read.listed),
            _ => Vec::new(),
        };
        let asked = (open.name(), sheet);
        let words = cx.new(|cx| ReshapeBox::new(asked, suits, source, assistant, cx));
        window.focus(&words.focus_handle(cx), cx);
        let events = cx.subscribe(&words, |view, _, event: &Reshape, cx| match event {
            // The page's own copy: the event goes once all heard it.
            Reshape::To(change) => view.take_change(change.clone(), cx),
            Reshape::Ask(words) => {
                view.close_pop(cx);
                view.ask_about(cx);
                say_there(view.assistant(), words, cx);
            }
        });
        open.pop = Some(Pop::Reshape {
            words,
            _events: events,
        });
        cx.notify();
    }

    fn take_change(&mut self, change: Reshaped, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        open.pop = None;
        let asks_anew = change.sql.is_some();
        let was = std::mem::take(&mut open.sheet);
        let (sheet, changed) = Changed::of(was, change, open.changed.take());
        let look = sheet.look.clone(); // drawn from the rows here
        open.sheet = sheet;
        open.changed = Some(changed);
        if asks_anew {
            self.run(cx);
        } else {
            self.redraw(look, cx);
        }
        cx.notify();
    }

    /// Said while a filter was added only for now.
    fn for_now(open: &Open, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        // An answer looked into is for now already.
        open.kept.as_ref()?;
        let extras = &open.sheet.extras;
        let changed = open.changed.as_ref();
        let said = if let Some(changed) = changed {
            changed.line()
        } else if let Some(step) = open.sheet.by {
            if extras.is_empty() {
                format!(
                    "By {} for now. The question itself hasn\u{2019}t changed.",
                    step.word()
                )
            } else {
                "This is for now. The question itself hasn\u{2019}t changed.".to_owned()
            }
        } else if let [first] = extras.as_slice() {
            format!(
                "{} is a filter for now. The question itself hasn\u{2019}t changed.",
                first.said().0
            )
        } else if extras.is_empty() {
            return None;
        } else {
            "These filters are for now. The question itself hasn\u{2019}t changed.".to_owned()
        };
        Some(
            div()
                .px(px(PAGE))
                .py(px(S2))
                .flex()
                .items_center()
                .gap(px(S2))
                .bg(rgb(palette.dock))
                .child(div().flex_1().min_w_0().truncate().child(said))
                .child(
                    Button::new(
                        "extras-clear",
                        if changed.is_some() { "Undo" } else { "Clear" },
                    )
                    .kind(Kind::Quiet)
                    .small()
                    .render(palette)
                    .debug_selector(|| "extras-clear".to_owned())
                    .on_click(cx.listener(|view, _, _, cx| {
                        if let Some(open) = &mut view.open {
                            if let Some(changed) = open.changed.take() {
                                open.sheet = changed.before;
                            } else {
                                open.sheet.extras.clear();
                                open.sheet.by = None;
                            }
                        }
                        view.run(cx);
                    })),
                )
                .child(
                    Button::new("extras-new", "Save as new")
                        .small()
                        .render(palette)
                        .on_click(cx.listener(|view, _, _, cx| view.save_as_new(cx))),
                )
                .child(
                    Button::new("extras-keep", "Keep it on this question")
                        .kind(Kind::Primary)
                        .small()
                        .render(palette)
                        .debug_selector(|| "extras-keep".to_owned())
                        .on_click(cx.listener(|view, _, _, cx| view.keep_extras(cx))),
                ),
        )
    }

    /// A filter and what it holds, pressed to change it.
    pub(super) fn pill(
        &self,
        open: &Open,
        blank: &Blank,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let name = &blank.name;
        let selector = format!("pill-{name}");
        // The press's own copy of the name.
        let pressed: Box<str> = name.clone();
        div()
            .relative()
            .child(
                pill_ground(SharedString::from(format!("pill-{name}")), palette)
                    .debug_selector(move || selector)
                    .hover(|s| s.bg(rgb(palette.hover)))
                    .child(
                        div()
                            .text_color(rgb(palette.muted))
                            .child(blank.called.to_string()),
                    )
                    .child(
                        div()
                            .medium()
                            .tabular()
                            .child(self.reader.read(cx).said(blank, &open.sheet.value(blank))),
                    )
                    .child(icon(Icon::ChevronDown, ICON_SMALL, palette.muted))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.pick_value(&pressed, window, cx);
                    })),
            )
            .children(self.pop(
                |pop| matches!(pop, Pop::Value(pick) if pick.blank == *name),
                window,
                palette,
                cx,
            ))
            .into_any_element()
    }

    /// "+ Filter": opens the column picker for `role` under itself.
    pub(super) fn adder(
        &self,
        id: &'static str,
        words: impl Into<SharedString>,
        role: Role,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        div()
            .relative()
            .child(
                Button::new(id, words)
                    .kind(Kind::Quiet)
                    .icon(Icon::Plus)
                    .render(palette)
                    .debug_selector(move || id.to_owned())
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.pick_column(role, window, cx);
                    })),
            )
            .children(self.pop(
                |pop| matches!(pop, Pop::Column(pick) if pick.role() == role),
                window,
                palette,
                cx,
            ))
            .into_any_element()
    }

    // ---- The answer ----

    /// What was found, drawn, with how it is drawn at its right; `whole`
    /// says it in a figure over the chart too.
    pub(super) fn answer(
        &self,
        open: &Open,
        whole: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let said = |title: String, detail: Option<SharedString>, ink: u32| {
            div()
                .py(px(S6))
                .flex()
                .flex_col()
                .gap(px(S2))
                .child(div().title().text_color(rgb(ink)).child(title))
                .children(detail.map(|detail| {
                    div()
                        .max_w(px(640.))
                        .text_color(rgb(palette.muted))
                        .child(detail)
                }))
                .into_any_element()
        };
        match &open.answer {
            Answer::Nothing if open.reading.is_some() => soon(
                "question-reading",
                div()
                    .py(px(S6))
                    .text_color(rgb(palette.muted))
                    .child("Reading\u{2026}"),
            )
            .into_any_element(),
            Answer::Nothing => div().into_any_element(),
            Answer::Needs(called) => said(
                format!("{called} needs a value"),
                Some("Fill it in above to see the answer.".into()),
                palette.work_text,
            ),
            Answer::Failed(why) if *why == OFFLINE => said(
                "Not read yet".to_owned(),
                // The reason is a cheap shared string.
                Some(why.clone()),
                palette.muted,
            ),
            Answer::Failed(why) => said(
                "It couldn\u{2019}t be answered".to_owned(),
                // The reason is a cheap shared string.
                Some(why.clone()),
                palette.danger,
            ),
            Answer::Absent(absent) => self.absent(open, absent, palette, cx),
            Answer::Read(read) => Self::read(open, read, whole, palette, cx),
        }
    }

    fn read(
        open: &Open,
        read: &Read,
        whole: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let rows = u64::try_from(read.listed.rows.len()).unwrap_or(u64::MAX);
        let headline = read
            .drawn
            .headline
            .clone() // a cheap shared string
            .unwrap_or_else(|| {
                if read.more {
                    first_said(read.listed.rows.len()).into()
                } else {
                    units::count(rows, "row", "rows").into()
                }
            });
        let fills = open.lists_rows();
        let fills = fills && open.why.is_none();
        let drawn = Self::drawn(open, read, fills, palette, cx);
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .map(|d| {
                if fills {
                    d.size_full().pb(px(S3))
                } else {
                    d.pb(px(S6))
                }
            })
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(S3))
                            .when(whole, |d| {
                                d.child(div().min_w_0().truncate().figure().child(headline))
                            })
                            .children(Self::read_further(open, read, palette, cx)),
                    )
                    .when(!matches!(open.side, Side::Look(_)), |d| {
                        d.child(Self::switch(read, palette, cx))
                    }),
            )
            .child(drawn)
            .children(Self::outlier_line(open, read, palette, cx))
            .children(open.why.as_ref().map(|(why, _)| why.clone())) // a handle
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .small()
                            .tabular()
                            .text_color(rgb(palette.muted))
                            .child(read_said(open, read)),
                    )
                    .children(Self::step_switch(open, read, palette, cx)),
            )
            .into_any_element()
    }

    /// The rows as they are drawn: filling the page where they are listed.
    fn drawn(
        open: &Open,
        read: &Read,
        fills: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        if read.listed.rows.is_empty() {
            return div()
                .py(px(S6))
                .text_color(rgb(palette.muted))
                .child("No rows match.")
                .into_any_element();
        }
        let press = matches!(open.mode, Mode::Asked).then(|| Self::press(cx));
        if fills && let Some(turned) = read.drawn.filling("answer", press.as_ref(), palette) {
            return div().flex_1().min_h_0().child(turned).into_any_element();
        }
        // Why it changed is read beside the change: both are in view.
        let tall = if open.why.is_some() {
            CHART * 0.6
        } else {
            CHART
        };
        if let Some(drawn) = read.drawn.view("answer", tall, press.as_ref(), palette) {
            return drawn;
        }
        let ways = Ways {
            press,
            sorted: open.sheet.sorted,
        };
        div()
            .map(|d| {
                if fills {
                    d.flex_1().min_h_0()
                } else {
                    d.h(px(tall + S6 * 2.))
                }
            })
            .child(charts::table("answer", &read.listed, &ways, palette))
            .into_any_element()
    }

    /// The charts likeliest to be wanted of these rows, then all of them.
    fn switch(read: &Read, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let now = read.drawn.chart();
        let choices = charts::likely(&read.listed, now)
            .into_iter()
            .map(|chart| (Some(chart), chart.name(), None))
            .chain([(None, "All charts", None)]);
        segmented(
            palette,
            "chart-switch",
            choices,
            Some(now),
            cx,
            |view: &mut Self, chart: Option<Chart>, _, cx| match chart {
                Some(chart) => {
                    if let Some(open) = &view.open {
                        let look = Look {
                            chart,
                            ..open.sheet.look.clone() // changed, then kept
                        };
                        view.redraw(look, cx);
                    }
                }
                None => view.open_look(cx),
            },
        )
    }

    // ---- Beside the answer ----

    /// An answer looked into has nothing of its own to say there.
    fn side(&self, open: &Open, palette: &Palette, cx: &Context<Self>) -> Option<AnyElement> {
        if open.closer.is_some() && matches!(open.side, Side::Facts) {
            return None;
        }
        let inside = match &open.side {
            Side::Facts => self.facts_panel(open, palette, cx),
            Side::Look(form) => Self::look_panel(open, form, palette, cx),
            Side::Blank(form) => Self::blank_panel(form, palette, cx),
        };
        Some(side_ground(palette).child(inside).into_any_element())
    }

    fn facts_panel(&self, open: &Open, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let blanks = &open.sheet.asks.blanks;
        let quiet = palette.muted;
        let line = |id: &'static str, which: Icon, words: String| {
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .h(px(CONTROL))
                .px(px(S2))
                .flex()
                .items_center()
                .gap(px(S2))
                .rounded(px(RADIUS))
                .child(icon(which, ICON, quiet))
                .child(div().flex_1().min_w_0().truncate().child(words))
        };
        let pressable =
            |d: Stateful<Div>| d.cursor_pointer().hover(|s| s.bg(rgb(palette.hover_side)));
        let came = open.kept.as_ref().map(|kept| &kept.came);
        let thread = came.and_then(|came| match came {
            CameFrom::Conversation(Some(id)) => self
                .threads
                .iter()
                .find(|(known, _)| known == id)
                .map(|(id, title)| (*id, title.to_string())),
            _ => None,
        });
        let origin = match thread {
            Some((id, title)) => pressable(line("came-from", Icon::Chat, title))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(QuestionsEvent::Thread(id)))),
            None => line(
                "came-from",
                match came {
                    Some(CameFrom::Conversation(_)) => Icon::Chat,
                    Some(CameFrom::Query) => Icon::Code,
                    Some(CameFrom::Explorer) => Icon::Table,
                    Some(CameFrom::Questions) | None => Icon::Question,
                },
                came.map_or("Questions", CameFrom::says).to_owned(),
            ),
        };
        let versions = match open.versions.as_slice() {
            [] => "Reading\u{2026}".to_owned(),
            [only] => format!("1, from {}", day_of(only.at)),
            [newest, ..] => format!("{}, the newest {}", open.versions.len(), day_of(newest.at)),
        };
        div()
            .child(
                section("Its own filters", palette)
                    .when(blanks.is_empty(), |d| {
                        d.child(
                            div()
                                .small()
                                .text_color(rgb(quiet))
                                .child("None. It always answers the same thing."),
                        )
                    })
                    .children(
                        blanks
                            .iter()
                            .map(|blank| Self::blank_card(blank, blank.says(), palette, cx)),
                    ),
            )
            .children(self.on_dashboards(open, palette, cx))
            .child(section("Came from", palette).child(origin))
            .child(
                section("Versions", palette).child(
                    pressable(line("versions", Icon::History, versions))
                        .on_click(cx.listener(|view, _, _, cx| view.open_versions(cx))),
                ),
            )
            .into_any_element()
    }

    /// A filter as its card: its name in the SQL, what it takes, and the
    /// pencil that changes it.
    pub(super) fn blank_card(
        blank: &Blank,
        says: String,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = SharedString::from(format!("blank-{}", blank.name));
        let selector = id.to_string();
        // The press's own copy of the name.
        let name: Box<str> = blank.name.clone();
        div()
            .id(id)
            .debug_selector(move || selector)
            .px(px(S3))
            .py(px(S2))
            .flex()
            .items_center()
            .gap(px(S2))
            .rounded(px(RADIUS))
            .border_1()
            .border_color(rgb(palette.border))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(palette.hover)))
            .child(
                div()
                    .flex_none()
                    .max_w(px(96.))
                    .truncate()
                    .mono()
                    .text_color(rgb(palette.accent))
                    .child(format!(":{}", blank.name)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(blank.called.to_string()))
                    .child(div().small().text_color(rgb(palette.muted)).child(says)),
            )
            .child(icon(Icon::Edit, 14., palette.muted))
            .on_click(cx.listener(move |view, _, window, cx| view.open_blank(&name, window, cx)))
            .into_any_element()
    }

    /// The side goes back to what the question is made of.
    pub(super) fn facts(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            open.side = Side::Facts;
        }
        cx.notify();
    }

    // ---- What the page's buttons do ----

    /// Its SQL as it was run: every filter filled in.
    fn filled(&self) -> Option<(SharedString, String)> {
        let open = self.open.as_ref()?;
        let title = open.name();
        // A filter that still needs a value leaves its name in the SQL.
        let sql = open
            .sheet
            .sql(self.source.dialect, today())
            .unwrap_or_else(|_| open.sheet.asks.sql.to_string());
        Some((SharedString::from(title.to_owned()), sql))
    }

    fn open_in_query(&self, cx: &mut Context<Self>) {
        if let Some((title, sql)) = self.filled() {
            let open = self.open.as_ref().filter(|open| !open.changing());
            let kept = open.and_then(|open| {
                // Changed in words it is a query of its own until it is kept.
                if open.changed.is_some() {
                    return None;
                }
                let (_, places) = open.sheet.as_kept(self.source.dialect, today())?;
                Some((open.kept.as_ref()?.id, places.into()))
            });
            let took = self.open.as_ref().and_then(|open| match &open.answer {
                Answer::Read(read) => Some(read.took),
                _ => None,
            });
            cx.emit(QuestionsEvent::OpenQuery {
                sql,
                title,
                question: kept,
                took,
            });
        }
    }

    fn ask_about(&self, cx: &mut Context<Self>) {
        let origin = self.shown().map_or(Origin::Query(None), Origin::Question);
        let about = self
            .filled()
            .and_then(|(name, sql)| About::new(name, origin, &sql))
            .map(|about| {
                let open = self.open.as_ref();
                let kept = open.and_then(|open| open.sheet.as_kept(self.source.dialect, today()));
                about.with_places(kept.map(|(_, places)| places.into()))
            });
        cx.emit(QuestionsEvent::Ask(about.map(Box::new)));
    }

    pub(super) fn keep_extras(&mut self, cx: &mut Context<Self>) {
        let dialect = self.source.dialect;
        let Some(open) = &mut self.open else {
            return;
        };
        let mut sheet = open.sheet.clone(); // as it was, should one not be kept
        match sheet.keep_extras(dialect) {
            Ok(()) => {
                open.sheet = sheet;
                self.save(cx);
            }
            Err(missing) => {
                open.trouble = Some(missing_said(&missing));
                cx.notify();
            }
        }
    }

    fn save_as_new(&mut self, cx: &mut Context<Self>) {
        let dialect = self.source.dialect;
        let Some(open) = &mut self.open else {
            return;
        };
        let mut sheet = open.sheet.clone(); // the question open stays as it is
        if let Err(missing) = sheet.keep_extras(dialect) {
            open.trouble = Some(missing_said(&missing));
            cx.notify();
            return;
        }
        // A new one starts where these filters stand now.
        let starts: Vec<Blank> = sheet
            .asks
            .blanks
            .iter()
            .map(|blank| {
                // It starts at a value: not at all but one, or a range.
                let starts = match sheet.value(blank) {
                    Value::One(one) => one,
                    Value::Many(many) => match <[_; 1]>::try_from(many) {
                        Ok([one]) => one,
                        Err(_) => blank.starts.clone(),
                    },
                    _ => blank.starts.clone(),
                };
                Blank {
                    starts,
                    ..blank.clone()
                }
            })
            .collect();
        sheet.asks.blanks = starts;
        let kept = open.kept.as_ref();
        let name = kept.map_or_else(|| open.name().to_owned(), |kept| format!("{} 2", kept.name));
        let new = sequelizer_store::NewQuestion {
            name: name.into(),
            folder: kept.map_or_default(|kept| kept.folder.clone()),
            look: sheet.look,
            asks: sheet.asks,
            ..Default::default()
        };
        cx.emit(QuestionsEvent::Save(Box::new(new)));
    }
}

pub(super) fn missing_said(missing: &super::Missing) -> SharedString {
    match missing {
        super::Missing::Nothing => "There is nothing to keep yet.".into(),
        super::Missing::Value(called) => format!("{called} needs a value.").into(),
        // A cheap shared string.
        super::Missing::Wrong(why) => why.clone(),
    }
}

/// What couldn't be done, under the page's head.
pub(super) fn trouble(open: &Open, palette: &Palette) -> Option<Div> {
    open.trouble.as_ref().map(|why| {
        div()
            .px(px(PAGE))
            .pb(px(S2))
            .text_color(rgb(palette.danger))
            .child(why.clone()) // a cheap shared string
    })
}

/// "Read just now, 84 ms".
fn read_said(open: &Open, read: &Read) -> String {
    if open.reading.is_some() {
        return "Reading\u{2026}".to_owned();
    }
    let ago = units::ago(read.at.elapsed().as_secs(), 0);
    let took = units::duration(read.took);
    if read.more {
        let first = first_said(read.listed.rows.len());
        if open.most < MOST_ASKED {
            format!("Read {ago}, {took}. {first}; there are more.")
        } else {
            format!("Read {ago}, {took}. {first}; Open in Query goes through them all.")
        }
    } else {
        format!("Read {ago}, {took}")
    }
}

/// "today", "yesterday", "3 days ago".
fn day_of(at: std::time::SystemTime) -> String {
    // A clock set back reads as today.
    let since = at.elapsed().unwrap_or_default().as_secs();
    if since < 86_400 {
        "today".to_owned()
    } else {
        units::ago(since, 0)
    }
}

/// The panel at the page's right.
pub(super) fn side_ground(palette: &Palette) -> Stateful<Div> {
    div()
        .id("question-side")
        .flex_none()
        .w(px(SIDE))
        .h_full()
        .overflow_y_scroll()
        .bg(rgb(palette.tree))
        .border_l_1()
        .border_color(rgb(palette.line))
}

pub(super) fn section(title: &'static str, palette: &Palette) -> Div {
    div()
        .p(px(S4))
        .flex()
        .flex_col()
        .gap(px(S2))
        .border_b_1()
        .border_color(rgb(palette.line))
        .child(div().pb(px(S1)).semibold().child(title))
}

fn pill_ground(id: impl Into<gpui::ElementId>, palette: &Palette) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(CONTROL))
        .max_w(px(320.))
        .px(px(S2))
        .flex()
        .items_center()
        .gap(px(S2 - 2.))
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.raised))
        .cursor_pointer()
}

fn button(id: &'static str, words: &'static str, which: Icon, palette: &Palette) -> Stateful<Div> {
    Button::new(id, words)
        .icon(which)
        .render(palette)
        .debug_selector(move || id.to_owned())
}
