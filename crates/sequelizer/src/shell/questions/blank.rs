//! One of a question's filters, being changed: what people see, what it
//! takes, where its list comes from, what it starts at, and whether it
//! may be left empty or changed at all.

use gpui::{
    AnyElement, Context, Entity, IntoElement, ParentElement, SharedString, Styled, Window, div,
    prelude::*, px, rgb,
};
use sequelizer_engine::question::{Accepts, Blank};

use super::look::{labelled, on_off};
use super::page::missing_said;
use super::sheet::source_typed;
use super::{Questions, Side, today};
use crate::assets::Icon;
use crate::field::TextField;
use crate::theme::Palette;
use crate::theme::size::{S2, S4, TIGHT};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, icon_button, segmented};

pub(super) struct BlankForm {
    /// As it will be, less what is typed below.
    blank: Blank,
    called: Entity<TextField>,
    from: Entity<TextField>,
    starts: Entity<TextField>,
    trouble: Option<SharedString>,
}

impl BlankForm {
    pub(super) const fn name(&self) -> &str {
        &self.blank.name
    }
}

impl Questions {
    /// Opens filter `name` at the side.
    pub(super) fn open_blank(&mut self, name: &str, _: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let Some(blank) = open.sheet.blank(name) else {
            return;
        };
        let blank = blank.clone(); // changed here, kept on Done
        let form = BlankForm {
            called: cx.new(|cx| TextField::new(&blank.called, cx).with_placeholder("Since")),
            from: cx.new(|cx| {
                TextField::new(blank.from.as_deref().unwrap_or_default(), cx)
                    .mono()
                    .with_placeholder("schema.table.column")
            }),
            starts: cx.new(|cx| TextField::new(&blank.starts, cx).with_placeholder("Any")),
            blank,
            trouble: None,
        };
        open.pop = None;
        open.side = Side::Blank(form);
        cx.notify();
    }

    fn change_blank(&mut self, change: impl FnOnce(&mut Blank), cx: &mut Context<Self>) {
        if let Some(Side::Blank(form)) = self.open.as_mut().map(|open| &mut open.side) {
            change(&mut form.blank);
            form.trouble = None;
        }
        cx.notify();
    }

    /// Done: the filter is as the form says, a kept question gains a
    /// version, and it is answered again.
    pub(super) fn keep_blank(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let Side::Blank(form) = &mut open.side else {
            return;
        };
        let called = form.called.read(cx).text().trim();
        let typed = form.from.read(cx).text().trim();
        let from = if form.blank.accepts == Accepts::List && !typed.is_empty() {
            let Some(from) = source_typed(&self.source.catalog, typed) else {
                form.trouble = Some(format!("There is no column {typed}.").into());
                cx.notify();
                return;
            };
            Some(from.into())
        } else {
            None
        };
        let blank = Blank {
            called: if called.is_empty() {
                sequelizer_engine::question::called(&form.blank.name).into()
            } else {
                called.into()
            },
            from,
            many: form.blank.many && form.blank.accepts == Accepts::List,
            starts: form.starts.read(cx).text().trim().into(),
            ..form.blank.clone()
        };
        // Tried on a copy first, so a start it can't take is said here.
        let mut sheet = open.sheet.clone();
        sheet.restart(&blank.name);
        if let Some(known) = sheet.asks.blanks.iter_mut().find(|b| b.name == blank.name) {
            *known = blank;
        }
        if let Err(missing @ super::Missing::Wrong(_)) = sheet.sql(self.source.dialect, today()) {
            form.trouble = Some(missing_said(&missing));
            cx.notify();
            return;
        }
        open.sheet = sheet;
        open.side = Side::Facts;
        if !open.changing() {
            self.save(cx);
        }
        self.run(cx);
    }

    pub(super) fn blank_panel(
        form: &BlankForm,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let blank = &form.blank;
        let list = blank.accepts == Accepts::List;
        div()
            .p(px(S4))
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .mono()
                            .semibold()
                            .text_color(rgb(palette.accent))
                            .child(format!(":{}", blank.name)),
                    )
                    .child(
                        icon_button("blank-close", Icon::Close, palette.muted, palette)
                            .on_click(cx.listener(|view, _, _, cx| view.facts(cx))),
                    ),
            )
            .child(labelled("Called", &form.called))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(TIGHT))
                    .child(div().medium().child("Accepts"))
                    .child(segmented(
                        palette,
                        "blank-accepts",
                        Accepts::ALL.map(|accepts| (accepts, accepts.name(), None)),
                        blank.accepts,
                        cx,
                        |view: &mut Self, accepts, _, cx| {
                            view.change_blank(|blank| blank.accepts = accepts, cx);
                        },
                    )),
            )
            .when(list, |d| {
                d.child(labelled("The list comes from", &form.from)).child(
                    switched(palette, "More than one", "Several values at once").child(on_off(
                        "blank-many",
                        blank.many,
                        palette,
                        cx,
                        |view, many, _, cx| view.change_blank(|blank| blank.many = many, cx),
                    )),
                )
            })
            .child(
                labelled("Starts at", &form.starts).when(blank.accepts == Accepts::Date, |d| {
                    d.child(
                        div()
                            .small()
                            .text_color(rgb(palette.muted))
                            .child("A date, or \u{201c}30 days ago\u{201d}"),
                    )
                }),
            )
            .children(Self::blank_rules(blank, palette, cx))
            .children(form.trouble.as_ref().map(|why| {
                div()
                    .small()
                    .text_color(rgb(palette.danger))
                    .child(why.clone()) // a cheap shared string
            }))
            .child(
                Button::new("blank-done", "Done")
                    .kind(Kind::Primary)
                    .render(palette)
                    .debug_selector(|| "blank-done".to_owned())
                    .w_full()
                    .justify_center()
                    .on_click(cx.listener(|view, _, _, cx| view.keep_blank(cx))),
            )
            .into_any_element()
    }

    /// Whether it may be left empty, and changed at all.
    fn blank_rules(blank: &Blank, palette: &Palette, cx: &Context<Self>) -> [gpui::Div; 2] {
        [
            switched(palette, "May be left empty", "Then it shows them all").child(on_off(
                "blank-empty",
                blank.may_be_empty,
                palette,
                cx,
                |view, on, _, cx| view.change_blank(|blank| blank.may_be_empty = on, cx),
            )),
            switched(palette, "Can be changed", "Off fixes it, and hides it").child(on_off(
                "blank-changes",
                blank.changes,
                palette,
                cx,
                |view, on, _, cx| view.change_blank(|blank| blank.changes = on, cx),
            )),
        ]
    }
}

/// A choice with its switch at the right, to be added.
fn switched(palette: &Palette, title: &'static str, said: &'static str) -> gpui::Div {
    div().flex().items_center().gap(px(S2)).child(
        div()
            .flex_1()
            .min_w_0()
            .child(div().medium().child(title))
            .child(div().small().text_color(rgb(palette.muted)).child(said)),
    )
}
