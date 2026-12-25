//! "A word people use": what the team means by revenue, or late, written
//! by hand: the word, what it means, its SQL and what else it is called.
//! Its SQL is tried through the person's own read-only session before it
//! is kept; one that doesn't run can still be kept, once they have seen
//! why.

use gpui::{
    AnyElement, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    KeyDownEvent, ParentElement, Render, SharedString, Styled, Subscription, Task, WeakEntity,
    Window, div, prelude::*, px, rgb, rgba,
};
use sequelizer_context::facts::Term;
use sequelizer_context::facts::form::{DatabaseForm, DatabaseSlot, TermForm};
use sequelizer_engine::result::Cell;
use sequelizer_sql::{Trial, trial};

use super::{Meaning, data};
use crate::assets::Icon;
use crate::field::{FieldEvent, TextField};
use crate::shell::questions::reader::{self as rows, Reader};
use crate::theme::size::{ICON_SMALL, PAGE, RADIUS_LARGE, S1, S2, S3, TIGHT};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, icon, icon_button, popover_shadow};
use crate::units;

const DIALOG: f32 = 440.;
/// Room for a line on how its SQL did, so nothing moves as it is said.
const TRIED: f32 = 36.;

pub(super) enum WordEvent {
    /// What it was called, if it is known already, and what it is now.
    Kept(Option<Box<str>>, Box<Term>),
    Removed(Box<str>),
    Closed,
}

/// How its SQL did.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Tried {
    NotYet,
    Trying,
    Runs(SharedString),
    Fails(SharedString),
    /// It isn't about one table: nothing to try.
    Cant,
}

pub(super) struct Word {
    /// The word as it is kept, when it is changed.
    was: Option<Box<str>>,
    owner: WeakEntity<Meaning>,
    name: Entity<TextField>,
    means: Entity<TextField>,
    sql: Entity<TextField>,
    also: Entity<TextField>,
    tried: Tried,
    /// Keep was pressed: kept once its SQL runs.
    keep_after: bool,
    trying: Option<Task<()>>,
    wrong: Option<SharedString>,
    fresh: bool,
    _events: [Subscription; 4],
}

impl EventEmitter<WordEvent> for Word {}

impl Focusable for Word {
    fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        self.name.read(cx).focus_handle(cx)
    }
}

impl Word {
    pub(super) fn new(
        was: Option<&Term>,
        owner: WeakEntity<Meaning>,
        cx: &mut Context<Self>,
    ) -> Self {
        let form = was.map_or_else(TermForm::default, TermForm::of);
        let mut field = |text: &str, hint: &'static str, mono: bool| {
            let field = cx.new(|cx| {
                let field = TextField::new(text, cx).with_placeholder(hint);
                if mono { field.mono() } else { field }
            });
            let events = cx.subscribe(&field, move |view: &mut Self, _, event, cx| match event {
                FieldEvent::Submit => view.keep(cx),
                FieldEvent::Changed => view.typed(mono, cx),
            });
            (field, events)
        };
        let (name, first) = field(&form.name, "Late", false);
        let (means, second) = field(&form.means, "Delivered after the day we promised", false);
        let (sql, third) = field(&form.sql, "shipments.delivered_at > shipments.due", true);
        let (also, fourth) = field(&form.also, "overdue, delayed", false);
        Self {
            was: was.map(|term| term.name.as_str().into()),
            owner,
            name,
            means,
            sql,
            also,
            tried: Tried::NotYet,
            keep_after: false,
            trying: None,
            wrong: None,
            fresh: true,
            _events: [first, second, third, fourth],
        }
    }

    /// Something was typed: what was wrong may not be, and SQL that
    /// changed hasn't been tried.
    fn typed(&mut self, sql: bool, cx: &mut Context<Self>) {
        self.wrong = None;
        self.keep_after = false;
        if sql {
            self.tried = Tried::NotYet;
            self.trying = None;
        }
        cx.notify();
    }

    /// The word as typed, or the first thing wrong with it.
    fn term(&self, cx: &Context<Self>) -> Result<Term, SharedString> {
        let text = |field: &Entity<TextField>| field.read(cx).text().trim().to_owned();
        let form = DatabaseForm {
            terms: vec![TermForm {
                name: text(&self.name),
                also: text(&self.also),
                sql: text(&self.sql),
                means: text(&self.means),
            }],
            ..DatabaseForm::default()
        };
        let built = form.build().map_err(|wrong| {
            wrong
                .first()
                .map_or_else(SharedString::default, |(slot, why)| {
                    let what = match slot {
                        DatabaseSlot::TermName(_) => "The word",
                        DatabaseSlot::TermSql(_) => "Its SQL",
                        DatabaseSlot::TermAlso(_) => "Also called",
                        _ => "What it means",
                    };
                    format!("{what}: {why}").into()
                })
        })?;
        let term = built
            .terms
            .into_iter()
            .next()
            .ok_or("Say the word first.")?;
        match self.taken(&term, cx) {
            Some(by) => Err(format!("\u{201c}{by}\u{201d} is a word here already.").into()),
            None => Ok(term),
        }
    }

    /// Another word that is said the same way.
    fn taken(&self, term: &Term, cx: &Context<Self>) -> Option<String> {
        let owner = self.owner.upgrade()?;
        let known = owner.read(cx).known.as_ref()?;
        let others = known.database.terms.iter();
        let mut others = others.filter(|kept| Some(kept.name.as_str()) != self.was.as_deref());
        let words = |term: &Term| -> Vec<String> {
            let also = term.also.iter().map(|word| word.as_str().to_lowercase());
            std::iter::once(term.name.as_str().to_lowercase())
                .chain(also)
                .collect()
        };
        let mine = words(term);
        let same = others.find(|kept| words(kept).iter().any(|word| mine.contains(word)))?;
        Some(same.name.to_string())
    }

    /// Runs its SQL once, reading nothing but the figure it comes to.
    fn try_it(&mut self, cx: &mut Context<Self>) {
        let sql = self.sql.read(cx).text().trim().to_owned();
        let asked = self.owner.upgrade().and_then(|owner| {
            let owner = owner.read(cx);
            let catalog = owner.catalog.as_ref()?;
            let reader = owner.reader.as_ref()?.upgrade()?;
            let dialect = reader.read(cx).window()?.capabilities().dialect;
            Some((trial(dialect, &sql, catalog)?, reader.downgrade()))
        });
        let Some((asked, reader)) = asked else {
            self.tried = Tried::Cant;
            self.trying = None;
            cx.notify();
            return;
        };
        self.tried = Tried::Trying;
        self.trying = Some(cx.spawn(async move |view, cx| {
            let read = Reader::read(&reader, asked.sql(), rows::MOST, cx).await;
            view.update(cx, |view, cx| {
                view.tried = match read {
                    Ok((_, page)) => {
                        let value = match page.cell(0, 0) {
                            Some(Cell::Text { text, .. }) => Some(text),
                            _ => None,
                        };
                        Tried::Runs(comes_to(&asked, value).into())
                    }
                    Err(why) => Tried::Fails(why),
                };
                view.trying = None;
                if std::mem::take(&mut view.keep_after) && matches!(view.tried, Tried::Runs(_)) {
                    view.keep(cx);
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Keeps it, its SQL tried first.
    fn keep(&mut self, cx: &mut Context<Self>) {
        let term = match self.term(cx) {
            Ok(term) => term,
            Err(wrong) => {
                self.wrong = Some(wrong);
                cx.notify();
                return;
            }
        };
        if self.tried == Tried::NotYet {
            self.try_it(cx);
        }
        if self.tried == Tried::Trying {
            self.keep_after = true;
            return;
        }
        cx.emit(WordEvent::Kept(self.was.take(), Box::new(term)));
    }

    fn said(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let line = |which: Icon, ink: u32, words: SharedString| {
            div()
                .flex()
                .gap(px(TIGHT))
                .small()
                .text_color(rgb(ink))
                .child(div().pt(px(1.)).child(icon(which, ICON_SMALL, ink)))
                .child(div().flex_1().min_w_0().line_clamp(2).child(words))
        };
        let muted = palette.muted;
        div().h(px(TRIED)).child(match &self.tried {
            // Its words under the field's edge, not its padding.
            Tried::NotYet => div().ml(px(-S2)).flex().child(
                Button::new("word-try", "Try it")
                    .kind(Kind::Quiet)
                    .disabled(self.sql.read(cx).text().trim().is_empty())
                    .render(palette)
                    .debug_selector(|| "word-try".to_owned())
                    .on_click(cx.listener(|view, _, _, cx| view.try_it(cx))),
            ),
            Tried::Trying => line(Icon::Flask, muted, "Trying it…".into()),
            // Shared strings: cheap references.
            Tried::Runs(words) => line(Icon::Check, palette.ok, words.clone()),
            Tried::Fails(why) => line(Icon::Alert, palette.danger, why.clone())
                .debug_selector(|| "word-failed".to_owned()),
            Tried::Cant => line(
                Icon::Question,
                muted,
                "Not tried: it doesn\u{2019}t say which one table it is about".into(),
            ),
        })
    }

    fn foot(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let keep = match self.tried {
            Tried::Fails(_) => "Keep anyway",
            _ => "Keep",
        };
        div()
            .flex()
            .items_center()
            .gap(px(S1))
            .children(self.was.is_some().then(|| {
                div().ml(px(-S2)).child(
                    Button::new("word-remove", "Remove")
                        .kind(Kind::Quiet)
                        .render(palette)
                        .debug_selector(|| "word-remove".to_owned())
                        .on_click(cx.listener(|view, _, _, cx| {
                            if let Some(was) = view.was.take() {
                                cx.emit(WordEvent::Removed(was));
                            }
                        })),
                )
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .small()
                    .text_color(rgb(palette.danger))
                    // A shared string: a cheap reference.
                    .children(self.wrong.clone()),
            )
            .child(
                Button::new("word-cancel", "Cancel")
                    .kind(Kind::Quiet)
                    .render(palette)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(WordEvent::Closed))),
            )
            .child(
                Button::new("word-keep", keep)
                    .kind(Kind::Primary)
                    .disabled(self.keep_after)
                    .render(palette)
                    .debug_selector(|| "word-keep".to_owned())
                    .on_click(cx.listener(|view, _, _, cx| view.keep(cx))),
            )
    }

    fn card(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        div()
            .id("meaning-word")
            .occlude()
            .w(px(DIALOG))
            .p(px(PAGE))
            .flex()
            .flex_col()
            .gap(px(S3))
            .rounded(px(RADIUS_LARGE))
            .bg(rgb(palette.work))
            .shadow(popover_shadow(palette))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().title().child("A word people use"))
                    .child(
                        icon_button("word-close", Icon::Close, palette.muted, palette)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(WordEvent::Closed))),
                    ),
            )
            .child(labelled("The word", "word-name", &self.name))
            .child(labelled("It means", "word-means", &self.means))
            .child(
                labelled("In SQL", "word-sql", &self.sql)
                    .child(div().pt(px(S1)).child(self.said(palette, cx))),
            )
            .child(labelled("Also called", "word-also", &self.also))
            .child(div().pt(px(S2)).child(self.foot(palette, cx)))
            .into_any_element()
    }
}

fn labelled(label: &'static str, id: &'static str, field: &Entity<TextField>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(S1))
        .child(div().small().medium().child(label))
        .child(
            div()
                .debug_selector(move || id.to_owned())
                // Entity handles are cheap references.
                .child(Entity::clone(field)),
        )
}

/// "It runs. True of 1,904 rows of shipments."
fn comes_to(asked: &Trial, value: Option<&str>) -> String {
    match (asked, value) {
        (Trial::Rows { table, .. }, Some(rows)) => {
            let rows = rows.parse::<u64>().map_or_else(
                |_| rows.to_owned(),
                |rows| units::count(rows, "row", "rows"),
            );
            format!("It runs. True of {rows} of {table}.")
        }
        (_, Some(value)) => match value.parse::<f64>() {
            Ok(figure) => format!("It runs, and comes to {}.", units::figure(figure)),
            Err(_) => format!("It runs, and comes to {value}."),
        },
        (_, None) => "It runs, but comes to nothing here.".to_owned(),
    }
}

impl Render for Word {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        if std::mem::take(&mut self.fresh) {
            let focus = self.name.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
        div()
            .id("meaning-word-behind")
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(palette.shadow))
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    cx.emit(WordEvent::Closed);
                }
            }))
            .child(self.card(palette, cx))
    }
}

impl Meaning {
    /// The session words are tried through: Questions' own, read-only.
    pub(in crate::shell) fn read_through(&mut self, reader: WeakEntity<Reader>) {
        self.reader = Some(reader);
    }

    /// Asks about a word: the one called `name`, or a new one.
    pub(super) fn open_word(&mut self, name: Option<&str>, cx: &mut Context<Self>) {
        let Some(known) = &self.known else { return };
        let was = name.and_then(|name| {
            let mut terms = known.database.terms.iter();
            terms.find(|term| term.name.as_str() == name)
        });
        let owner = cx.weak_entity();
        // The dialog's own copy: the page may be read again under it.
        let was = was.cloned();
        let word = cx.new(|cx| Word::new(was.as_ref(), owner, cx));
        let events = cx.subscribe(&word, |meaning, _, event, cx| {
            meaning.word = None;
            match event {
                // The store's job owns what was said.
                WordEvent::Kept(was, term) => {
                    meaning.keep_word(was.clone(), Some(Term::clone(term)), cx);
                }
                WordEvent::Removed(was) => meaning.keep_word(Some(was.clone()), None, cx),
                WordEvent::Closed => {}
            }
            cx.notify();
        });
        self.word = Some((word, events));
        cx.notify();
    }

    fn keep_word(&self, was: Option<Box<str>>, term: Option<Term>, cx: &Context<Self>) {
        self.keep(
            move |store, place| data::keep_word(store, place, was.as_deref(), term),
            |meaning, (), cx| meaning.changed(cx),
            cx,
        );
    }

    /// Each word and its SQL.
    #[cfg(test)]
    #[cfg(feature = "server-tests")]
    pub(in crate::shell) fn words(&self) -> Vec<(String, String)> {
        let terms = self.known.iter().flat_map(|k| &k.database.terms);
        terms
            .map(|term| (term.name.to_string(), term.sql.to_string()))
            .collect()
    }

    /// The word being written, over the page.
    pub(in crate::shell) fn word(&self) -> Option<gpui::AnyView> {
        // An entity handle is a cheap reference.
        self.word.as_ref().map(|(word, _)| word.clone().into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_says_what_it_comes_to() {
        let rows = Trial::Rows {
            sql: String::new(),
            table: "shipments".into(),
        };
        let figure = Trial::Figure { sql: String::new() };
        assert_eq!(
            comes_to(&rows, Some("1904")),
            "It runs. True of 1,904 rows of shipments."
        );
        assert_eq!(
            comes_to(&rows, Some("1")),
            "It runs. True of 1 row of shipments."
        );
        assert_eq!(
            comes_to(&figure, Some("2024-01-01")),
            "It runs, and comes to 2024-01-01."
        );
        assert_eq!(
            comes_to(&figure, None),
            "It runs, but comes to nothing here."
        );
    }
}
