//! Saved views of a dashboard: what its filters hold, under a name
//! ("West coast, last month"), one press away. Which one is on is never
//! kept: it is the one whose values the filters hold.

use gpui::{
    AnyElement, Context, Div, Entity, Focusable as _, IntoElement, ParentElement, SharedString,
    Styled, Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::question::Step;
use sequelizer_store::KeptView;

use super::page::pill;
use super::{Dashboards, Open, Pop};
use crate::assets::Icon;
use crate::field::{FieldEvent, TextField};
use crate::shell::questions::reader::Reader;
use crate::shell::questions::sheet::{Value, Values};
use crate::theme::Palette;
use crate::theme::size::{ICON_SMALL, LIST, S1, S2};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, icon, icon_button, menu_panel, menu_row, menu_rule, tip};

/// How wide the panel is.
const WIDTH: f32 = 260.;

/// What the filters of `open` hold, and what its answers are gathered by,
/// as a view is kept; the filters at their start are left out.
fn held(open: &Open) -> String {
    let filters = open.board.filters.iter();
    let set = filters.filter(|filter| !open.values.is_at_start(filter));
    let lines = set.map(|filter| {
        let value = open.values.of(filter).as_text();
        format!("{}\t{value}", filter.name)
    });
    let by = open.by.map(|by| format!("\t{}", by.word()));
    lines.chain(by).collect::<Vec<_>>().join("\n")
}

/// Starts a line that says what a value is called, for another day when
/// nobody has picked it by its name yet.
const NAMED: &str = "\tnamed\t";

/// What the values `open`'s filters hold are called, a line each.
fn names(open: &Open, reader: &Reader) -> Vec<String> {
    let filters = open.board.filters.iter();
    let held = filters.filter_map(|filter| match open.values.of(filter) {
        Value::Many(values) | Value::AllBut(values) => Some((filter.from.as_ref()?, values)),
        _ => None,
    });
    held.flat_map(|(source, values)| {
        values.into_iter().filter_map(|value| {
            let called = reader.name_of(source, &value)?;
            // The line owns its words.
            let named = Value::Many(vec![source.clone(), called.into(), value]);
            Some(format!("{NAMED}{}", named.as_text()))
        })
    })
    .collect()
}

/// Whether `view` is what the filters hold, `now`, whatever its values are
/// called.
fn is_on(view: &KeptView, now: &str) -> bool {
    let kept = view.holds.lines().filter(|line| !line.starts_with(NAMED));
    kept.eq(now.lines())
}

/// A view's values, and what answers are gathered by.
fn read(holds: &str) -> (Values, Option<Step>) {
    let mut values = Values::default();
    let mut by = None;
    for line in holds.lines().filter(|line| !line.starts_with(NAMED)) {
        match line.split_once('\t') {
            Some(("", word)) => by = Step::of_word(word),
            Some((name, value)) => {
                if let Some(value) = Value::of_text(value) {
                    values.set(name, value);
                }
            }
            None => {}
        }
    }
    (values, by)
}

impl Dashboards {
    fn views(&self, open: &Open) -> &[KeptView] {
        let kept = self.list.iter().find(|kept| Some(kept.id) == open.id);
        kept.map_or(&[], |kept| &kept.views)
    }

    /// The view whose values the filters hold now.
    fn view_on(&self, open: &Open) -> Option<&KeptView> {
        let now = held(open);
        self.views(open).iter().find(|view| is_on(view, &now))
    }

    /// Over the page: which view it is, where there is one to pick or to
    /// save.
    pub(super) fn views_pill(
        &self,
        open: &Open,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<Div> {
        open.id?;
        if self.views(open).is_empty() && !open.is_filtered() {
            return None;
        }
        let on = self.view_on(open).map(|view| view.name.to_string());
        let said = on.unwrap_or_else(|| {
            let said = if open.is_filtered() {
                "Not saved"
            } else {
                "As it starts"
            };
            said.to_owned()
        });
        Some(
            div()
                .relative()
                .child(
                    pill("dashboard-views".into(), palette)
                        .debug_selector(|| "dashboard-views".to_owned())
                        .child(div().text_color(rgb(palette.muted)).child("View"))
                        .child(div().medium().truncate().child(said))
                        .child(icon(Icon::ChevronDown, ICON_SMALL, palette.muted))
                        .on_click(cx.listener(|view, _, window, cx| view.open_views(window, cx))),
                )
                .children(self.pop(|pop| matches!(pop, Pop::Views { .. }), window, palette, cx)),
        )
    }

    pub(super) fn open_views(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let naming = self.open.as_ref().is_some_and(|open| {
            // Only what isn't one already is there to save.
            open.is_filtered() && self.view_on(open).is_none()
        });
        let name = naming.then(|| {
            let name = cx.new(|cx| TextField::new("", cx).with_placeholder("West coast"));
            let events = cx.subscribe(&name, |view, _, event: &FieldEvent, cx| {
                if let FieldEvent::Submit = event {
                    view.save_view(cx);
                }
                cx.notify();
            });
            name.read(cx).focus_handle(cx).focus(window, cx);
            (name, events)
        });
        self.show_pop(Pop::Views { name }, cx);
    }

    fn save_view(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let Some(Pop::Views {
            name: Some((name, _)),
        }) = &open.pop
        else {
            return;
        };
        let name: Box<str> = name.read(cx).text().trim().into();
        let Some(id) = open.id.filter(|_| !name.is_empty()) else {
            return;
        };
        let view = KeptView {
            name,
            holds: [vec![held(open)], names(open, self.reader.read(cx))]
                .concat()
                .join("\n")
                .into(),
        };
        open.pop = None;
        self.keep(
            move |store, _| store.keep_view(id, &view),
            |view, done, _| {
                if let Err(reason) = done {
                    view.trouble(reason);
                }
            },
            cx,
        );
        cx.notify();
    }

    fn forget_view(&self, name: Box<str>, cx: &Context<Self>) {
        let Some(id) = self.shown() else {
            return;
        };
        self.keep(
            move |store, _| store.forget_view(id, &name),
            |view, done, _| {
                if let Err(reason) = done {
                    view.trouble(reason);
                }
            },
            cx,
        );
    }

    /// Has the filters hold what the view does, and nothing else.
    fn take_view(&mut self, holds: &str, cx: &mut Context<Self>) {
        self.reader.update(cx, |reader, _| {
            let named = holds.lines().filter_map(|line| line.strip_prefix(NAMED));
            for value in named.filter_map(Value::of_text) {
                if let Value::Many(words) = value
                    && let [source, called, value] = words.as_slice()
                {
                    reader.note_name(source, value, called);
                }
            }
        });
        if let Some(open) = &mut self.open {
            (open.values, open.by) = read(holds);
            open.pop = None;
        }
        self.read(cx);
        cx.notify();
    }

    pub(super) fn views_menu(
        &self,
        open: &Open,
        name: Option<&Entity<TextField>>,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let on = self.view_on(open).map(|view| &view.name);
        let tick = || icon(Icon::Check, ICON_SMALL, palette.accent);
        let start = menu_row("view-start", "As it starts", None, true, palette)
            .debug_selector(|| "view-start".to_owned())
            .when(!open.is_filtered(), |d| d.child(tick()))
            .on_click(cx.listener(|view, _, _, cx| view.take_view("", cx)));
        let kept = self.views(open).iter().enumerate().map(|(at, view)| {
            // Each press's own copies.
            let (holds, gone) = (view.holds.clone(), view.name.clone());
            menu_row(("view", at), view.name.to_string(), None, true, palette)
                .debug_selector(move || format!("view-{at}"))
                .when(on == Some(&view.name), |d| d.child(tick()))
                .child(
                    icon_button(("view-gone", at), Icon::Close, palette.muted, palette)
                        .debug_selector(move || format!("view-gone-{at}"))
                        .tooltip(tip("Remove this view", None))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            cx.stop_propagation();
                            // The store's own copy.
                            view.forget_view(gone.clone(), cx);
                        })),
                )
                .on_click(cx.listener(move |view, _, _, cx| view.take_view(&holds, cx)))
        });
        let save = name.map(|name| {
            let typed = name.read(cx).text().trim();
            let taken = self.views(open).iter().any(|view| *view.name == *typed);
            div()
                .p(px(S2))
                .flex()
                .items_center()
                .gap(px(S1))
                // An entity handle is a cheap reference.
                .child(div().flex_1().min_w_0().child(name.clone()))
                .child(
                    Button::new("view-save", if taken { "Replace" } else { "Save" })
                        .kind(Kind::Primary)
                        .disabled(typed.is_empty())
                        .render(palette)
                        .debug_selector(|| "view-save".to_owned())
                        .on_click(cx.listener(|view, _, _, cx| view.save_view(cx))),
                )
        });
        menu_panel(palette)
            .occlude()
            .mt(px(S1))
            .w(px(WIDTH))
            .child(
                div()
                    .id("views")
                    .max_h(px(LIST))
                    .overflow_y_scroll()
                    .child(start)
                    .children(kept),
            )
            .children(save.map(|save| {
                div()
                    .child(menu_rule(palette))
                    .child(
                        div()
                            .px(px(S2))
                            .pt(px(S1))
                            .small()
                            .text_color(rgb(palette.muted))
                            .child(SharedString::from("Save what the filters hold as")),
                    )
                    .child(save)
            }))
            .into_any_element()
    }
}
