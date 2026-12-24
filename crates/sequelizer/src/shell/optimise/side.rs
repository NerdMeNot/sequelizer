//! Beside a finding: the way from what was found to knowing it helped,
//! and the next thing to press.

use gpui::{
    AnyElement, Context, Div, IntoElement, ParentElement, Styled, div, prelude::*, px, rgb,
};
use sequelizer_engine::optimise::{Finding, What, span_said};

use super::ground::ground;
use super::{Optimise, SettingAside};
use crate::assets::Icon;
use crate::field::{FieldEvent, TextField};
use crate::theme::Palette;
use crate::theme::size::{PAGE, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, icon};

const SIDE: f32 = 256.;
const STEP: f32 = 22.;

impl Optimise {
    pub(super) fn side(
        &self,
        key: &str,
        finding: &Finding,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let place = self.place.as_ref();
        let ground = place.and_then(|place| ground(place, &self.siblings));
        let on = ground.as_ref().map(|ground| ground.name.to_string());
        let here = self.here();
        let index = matches!(finding.what, What::Index(_));
        let rewrite = matches!(finding.what, What::Hidden { .. });
        let made = self.made.iter().any(|followed| *followed.made.key == *key);
        let tried =
            self.outcome(key).is_some_and(|o| o.result.is_ok()) || self.rewritten_the_same(key);
        let span = self
            .found()
            .map_or_else(String::new, |found| span_said(found.facts.span));

        let mut steps = vec![(
            "Found".to_owned(),
            if index || rewrite {
                format!("In {span} of statistics")
            } else {
                "In what the server counts".to_owned()
            },
        )];
        if index || rewrite {
            let (does, said) = if index {
                ("Try it", "Built, timed and undone")
            } else {
                ("Compare it", "The same rows, and faster")
            };
            steps.push(match &on {
                Some(on) => (format!("{does} on {on}"), said.to_owned()),
                None => (
                    does.to_owned(),
                    "No environment is free to try on".to_owned(),
                ),
            });
        }
        steps.push(if rewrite {
            (
                "Change the query".to_owned(),
                "Where it is sent from".to_owned(),
            )
        } else {
            (format!("Run it on {here}"), "You run the SQL".to_owned())
        });
        if index {
            steps.push((
                "Check it helped".to_owned(),
                "Measured for a week".to_owned(),
            ));
        }
        let last = steps.len() - 1;
        let now = match (made, tried) {
            (true, _) => last,
            (false, true) => 2,
            (false, false) => 1,
        };
        let steps = steps
            .into_iter()
            .enumerate()
            .map(|(at, (does, said))| step(at, now, &does, &said, palette));
        div()
            .w(px(SIDE))
            .flex_none()
            .h_full()
            .bg(rgb(palette.work))
            .border_l_1()
            .border_color(rgb(palette.line))
            .p(px(S3))
            .flex()
            .flex_col()
            .gap(px(S1))
            .children(steps)
            .child(self.next(key, finding, on.as_deref(), tried, palette, cx))
            .child(div().flex_1())
            .child(self.set_it_aside(key, palette, cx))
    }

    /// The button that matters now, and what it does.
    fn next(
        &self,
        key: &str,
        finding: &Finding,
        on: Option<&str>,
        tried: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let (try_key, sql_key) = (key.to_owned(), key.to_owned()); // each press's own
        let here = self.here();
        let table = finding.table_said();
        let index = matches!(finding.what, What::Index(_));
        let busy = self.trying.is_some();
        // Tried already, the SQL is next; it can be tried again.
        let first = index && !tried && on.is_some();
        let trying = on.filter(|_| index).map(|on| {
            Button::new(
                "try-it",
                if tried {
                    "Try it again".to_owned()
                } else {
                    format!("Try it on {on}")
                },
            )
            .kind(if first { Kind::Primary } else { Kind::Quiet })
            .icon(Icon::Flask)
            .disabled(busy)
            .render(palette)
            .debug_selector(|| "try-it".to_owned())
            .on_click(cx.listener(move |view, _, _, cx| view.try_it(&try_key, cx)))
        });
        let sql = (!matches!(finding.what, What::Hidden { .. })).then(|| {
            Button::new("open-sql", format!("Open the SQL for {here}"))
                .kind(if first { Kind::Quiet } else { Kind::Primary })
                .icon(Icon::Code)
                .disabled(busy)
                .render(palette)
                .debug_selector(|| "open-sql".to_owned())
                .on_click(cx.listener(move |view, _, _, cx| view.open_sql(&sql_key, cx)))
        });
        let said = match (&finding.what, on, first) {
            (What::Index(_), Some(on), true) => format!(
                "Holds writes to {table} on {on} for a few seconds, then puts it back as it was."
            ),
            (What::Index(_), None, _) => {
                "Every environment of this database is protected, so there is nowhere to try it \
                 first. Add a staging one and it is tried there."
                    .to_owned()
            }
            (What::Hidden { .. }, ..) => {
                "Nothing is changed for you: the query is changed where it is sent from.".to_owned()
            }
            _ => "Opens in Query. You run it there.".to_owned(),
        };
        let buttons = if first { [trying, sql] } else { [sql, trying] };
        div()
            .mt(px(S3))
            .flex()
            .flex_col()
            .gap(px(S2))
            .children(
                buttons
                    .into_iter()
                    .flatten()
                    .map(|button| button.w_full().justify_center()),
            )
            .child(
                div()
                    .px(px(S1))
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(said),
            )
    }

    /// "Set it aside", and why, asked in its place.
    fn set_it_aside(&self, key: &str, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let asking = self.setting_aside.as_ref().filter(|a| a.key == key);
        let key = key.to_owned(); // the press's own
        let Some(asking) = asking else {
            return Button::new("set-aside", "Set it aside")
                .kind(Kind::Quiet)
                .icon(Icon::Close)
                .render(palette)
                .debug_selector(|| "set-aside".to_owned())
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.ask_why(key.clone(), window, cx); // may be pressed again
                }))
                .into_any_element();
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(
                div()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child("Why, for whoever looks next. It can stay empty."),
            )
            // An entity handle is a cheap reference.
            .child(asking.field.clone())
            .child(
                Button::new("set-aside-now", "Set it aside")
                    .keys("↵")
                    .render(palette)
                    .debug_selector(|| "set-aside-now".to_owned())
                    .on_click(cx.listener(|view, _, _, cx| view.put_aside(cx))),
            )
            .into_any_element()
    }

    pub(super) fn ask_why(
        &mut self,
        key: String,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let field = cx.new(|cx| TextField::new("", cx).with_placeholder("It runs only at night"));
        let events = cx.subscribe(&field, |view, _, event: &FieldEvent, cx| {
            if matches!(event, FieldEvent::Submit) {
                view.put_aside(cx);
            }
        });
        let focus = gpui::Focusable::focus_handle(field.read(cx), cx);
        focus.focus(window, cx);
        self.setting_aside = Some(SettingAside {
            key,
            field,
            _events: events,
        });
        cx.notify();
    }

    pub(super) fn put_aside(&mut self, cx: &mut Context<Self>) {
        let Some(asked) = self.setting_aside.take() else {
            return;
        };
        let Some((finding, _)) = self.case(&asked.key) else {
            return;
        };
        let aside = sequelizer_store::Aside {
            title: finding.title().into(),
            saves_ms: finding.saves_ms,
            said: asked.field.read(cx).text().trim().into(),
            key: asked.key.into(),
            at: super::now(),
        };
        self.decide(move |store, server| store.put_aside(server, &aside), cx);
        self.show(super::Page::ToDo, cx);
    }
}

/// Step `at` of the way: done with a tick, the one under way tinted.
fn step(at: usize, now: usize, does: &str, said: &str, palette: &Palette) -> Div {
    let (done, current) = (at < now, at == now);
    let mark = div()
        .size(px(STEP))
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .small()
        .semibold()
        .map(|d| {
            if done {
                d.bg(rgb(palette.selection))
                    .child(icon(Icon::Check, 12., palette.accent))
            } else if current {
                d.bg(rgb(palette.accent))
                    .text_color(rgb(palette.on_accent))
                    .child((at + 1).to_string())
            } else {
                d.border_1()
                    .border_color(rgb(palette.strong))
                    .text_color(rgb(palette.muted))
                    .child((at + 1).to_string())
            }
        });
    div()
        .px(px(S2))
        .py(px(S2))
        .flex()
        .items_center()
        .gap(px(S3))
        .rounded(px(PAGE * 0.3))
        .when(current, |d| d.bg(rgb(palette.selection)))
        .child(mark)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .map(|d| if current { d.semibold() } else { d.medium() })
                        .child(does.to_owned()),
                )
                .child(
                    div()
                        .small()
                        .truncate()
                        .text_color(rgb(palette.muted))
                        .child(said.to_owned()),
                ),
        )
        .pr(px(S4))
}
