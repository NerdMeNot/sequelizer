//! A query as the server's statistics keep it has `$1` where its constants
//! were. Most are chosen from what the tables hold; one no column says
//! the values of (the format of a date, say) is asked for here, once.

use gpui::{
    AnyElement, App, Context, Entity, Focusable as _, IntoElement, ParentElement, Styled,
    Subscription, WeakEntity, Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::optimise::CantTry;

use super::Optimise;
use crate::field::{FieldEvent, TextField};
use crate::shell::flat::card;
use crate::theme::Palette;
use crate::theme::size::{S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind};

const ROW: f32 = 36.;

/// Parameters and what each stands for.
pub(super) type Given = Vec<(u32, Box<str>)>;

/// What goes on once it is said.
pub(super) enum Then {
    Try,
    Compare { sql: Box<str>, by_ai: bool },
}

pub(super) struct Asking {
    key: String,
    then: Then,
    fields: Vec<(u32, Entity<TextField>)>,
    /// Not drawn yet.
    fresh: bool,
    _events: Vec<Subscription>,
}

/// Copied out of the error, which is said in its place otherwise.
fn unsaid(why: &CantTry) -> Option<Vec<u32>> {
    match why {
        CantTry::NoValues(missing) => Some(missing.to_vec()),
        _ => None,
    }
}

/// The parameters only a person can say, if that is what went wrong.
pub(super) fn missing(error: &crate::db::Error) -> Option<Vec<u32>> {
    match error {
        crate::db::Error::Pg(sequelizer_pg::Error::CantTry(why)) => unsaid(why),
        crate::db::Error::MySql(sequelizer_mysql::Error::CantTry(why)) => unsaid(why),
        _ => None,
    }
}

impl Optimise {
    /// What was said of `key`'s query so far.
    pub(super) fn given(&self, key: &str) -> Given {
        let given = self.given.iter().find(|(of, _)| of == key);
        // The run's own: it goes to another thread.
        given.map_or_else(Vec::new, |(_, given)| given.clone())
    }

    pub(super) fn ask_what(
        &mut self,
        key: String,
        missing: Vec<u32>,
        then: Then,
        cx: &mut Context<Self>,
    ) {
        let fields: Vec<_> = missing
            .into_iter()
            .map(|number| {
                let field = cx.new(|cx| {
                    let field = TextField::new("", cx).mono().frameless();
                    field.with_placeholder("As the app sends it, without quotes")
                });
                (number, field)
            })
            .collect();
        let events = fields.iter().map(|(_, field)| {
            cx.subscribe(field, |view, _, event: &FieldEvent, cx| {
                if matches!(event, FieldEvent::Submit) {
                    view.go_on(cx);
                }
            })
        });
        let events = events.collect();
        self.asking = Some(Asking {
            key,
            then,
            fields,
            fresh: true,
            _events: events,
        });
        cx.notify();
    }

    /// Everything said: what waited for it goes on.
    fn go_on(&mut self, cx: &mut Context<Self>) {
        let said = |asking: &Asking, cx: &App| -> Given {
            let fields = asking.fields.iter();
            let said = fields.map(|(n, field)| (*n, field.read(cx).text().into()));
            said.filter(|(_, text): &(u32, Box<str>)| !text.is_empty())
                .collect()
        };
        let Some(asking) = self
            .asking
            .take_if(|asking| said(asking, cx).len() == asking.fields.len())
        else {
            return;
        };
        let new = said(&asking, cx);
        let key = asking.key;
        match self.given.iter_mut().find(|(of, _)| *of == key) {
            Some((_, given)) => given.extend(new),
            None => self.given.push((key.clone(), new)), // both keep it
        }
        match asking.then {
            Then::Try => self.try_it(&key, cx),
            Then::Compare { sql, by_ai } => self.compare_with(&key, &sql, by_ai, cx),
        }
    }

    /// `1=YYYY-MM,2=…` typed and gone on with, for development and tests.
    pub(in crate::shell) fn say(&mut self, said: &str, cx: &mut Context<Self>) {
        let Some(asking) = &self.asking else {
            return;
        };
        for (number, text) in said.split(',').filter_map(|one| one.split_once('=')) {
            let field = asking.fields.iter().find(|(n, _)| n.to_string() == number);
            if let Some((_, field)) = field {
                field.update(cx, |field, cx| field.set_text(text, cx));
            }
        }
        self.go_on(cx);
    }

    /// The question, wherever `key` is shown.
    pub(super) fn asking_card(
        &self,
        key: &str,
        this: WeakEntity<Self>,
        palette: &Palette,
    ) -> Option<AnyElement> {
        let asking = self.asking.as_ref().filter(|asking| asking.key == key)?;
        let rows = asking.fields.iter().map(|(number, field)| {
            div()
                .h(px(ROW))
                .px(px(S4))
                .flex()
                .items_center()
                .gap(px(S3))
                .border_t_1()
                .border_color(rgb(palette.line))
                .child(
                    div()
                        .w(px(28.))
                        .flex_none()
                        .mono()
                        .text_color(rgb(palette.code.parameter))
                        .child(format!("${number}")),
                )
                // An entity handle is a cheap reference.
                .child(div().flex_1().child(field.clone()))
        });
        let title = if asking.fields.len() == 1 {
            "What does it stand for?"
        } else {
            "What do they stand for?"
        };
        Some(
            card(palette)
                .debug_selector(|| "asking-values".to_owned())
                .flex()
                .flex_col()
                .child(div().p(px(S4)).child(div().semibold().child(title)).child(
                    div().text_color(rgb(palette.muted)).child(
                        "The server\u{2019}s statistics leave constants out, and nothing \
                             in the tables says what goes here.",
                    ),
                ))
                .children(rows)
                .child(
                    div()
                        .px(px(S4))
                        .py(px(S3))
                        .flex()
                        .border_t_1()
                        .border_color(rgb(palette.line))
                        .child(
                            Button::new("go-on", "Go on")
                                .kind(Kind::Primary)
                                .keys("↵")
                                .render(palette)
                                .debug_selector(|| "go-on".to_owned())
                                .on_click(move |_: &gpui::ClickEvent, _: &mut Window, cx| {
                                    // The window closed meanwhile.
                                    this.update(cx, Self::go_on).ok();
                                }),
                        ),
                )
                .into_any_element(),
        )
    }

    /// Puts the cursor in the first box the first time it is drawn, unless
    /// the person has gone to another part of the window.
    pub(super) fn focus_asked(&mut self, window: &mut Window, cx: &mut App) {
        let here = self.focus.contains_focused(window, cx);
        let asking = self.asking.as_mut().filter(|asking| asking.fresh);
        let Some(asking) = asking else {
            return;
        };
        asking.fresh = false;
        if let Some((_, field)) = asking.fields.first().filter(|_| here) {
            field.read(cx).focus_handle(cx).focus(window, cx);
        }
    }
}
