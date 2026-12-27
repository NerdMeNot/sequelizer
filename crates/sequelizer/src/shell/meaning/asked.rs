//! "Your questions, asked again": what describing the database changed,
//! shown on the person's own questions. Each keeps the query it was
//! answered with; asked again in the same words, the model writes one
//! with what is known now, and both run on today's rows, as the person,
//! read-only. Nothing is asked until they press for it, and no row is
//! sent.

use gpui::{
    AnyElement, Context, Div, Entity, IntoElement, ParentElement, SharedString, Stateful, Styled,
    Task, WeakEntity, div, prelude::*, px, rgb,
};
use sequelizer_store::{Actor, Audit, Error, Scope, Store};

use super::Meaning;
use super::page::card;
use crate::assets::Icon;
use crate::charts::Listed;
use crate::local::Local;
use crate::shell::assistant::Assistant;
use crate::shell::questions::reader::{self as rows, Reader};
use crate::shell::questions::versions::changed_lines;
use crate::shell::questions::{Answered, answer_of};
use crate::sideways::across;
use crate::sql_text;
use crate::theme::Palette;
use crate::theme::size::{ICON_SMALL, PAGE, RADIUS, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, icon};
use crate::units;

/// Questions asked again at most: each is a few requests to the model.
const MOST: u32 = 5;
/// Lines of a query drawn on each side.
const LINES: usize = 40;
/// The values of a first row said, in place of a table.
const CELLS: usize = 3;
/// What an answer comes to, in the list.
const FIGURE: f32 = 220.;

/// What a query came to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Came {
    To {
        said: SharedString,
        rows: Vec<Box<[Option<Box<str>>]>>,
    },
    Nowhere(SharedString),
}

impl Came {
    fn of(read: Result<Answered, SharedString>) -> Self {
        match read {
            Ok(read) => Self::to(read.listed, read.more),
            Err(why) => Self::Nowhere(why),
        }
    }

    fn to(listed: Listed, more: bool) -> Self {
        let said = comes_to(&listed, more).into();
        let mut rows: Vec<Box<[Option<Box<str>>]>> = listed
            .rows
            .into_iter()
            .map(|row| row.into_iter().map(|cell| cell.map(plain)).collect())
            .collect();
        // Two queries may give the same rows in another order.
        rows.sort_unstable();
        Self::To { said, rows }
    }

    /// A shared string: a cheap reference.
    fn said(&self) -> SharedString {
        match self {
            Self::To { said, .. } => said.clone(),
            Self::Nowhere(_) => "Couldn\u{2019}t say".into(),
        }
    }

    fn why(&self) -> Option<SharedString> {
        match self {
            Self::To { .. } => None,
            // A shared string: a cheap reference.
            Self::Nowhere(why) => Some(why.clone()),
        }
    }
}

/// A figure without the zeros its type pads it with: 220.00 is 220.
fn plain(cell: Box<str>) -> Box<str> {
    let decimal = cell.contains('.')
        && !cell.contains(['e', 'E'])
        && cell.parse::<f64>().is_ok_and(f64::is_finite);
    if decimal {
        cell.trim_end_matches('0').trim_end_matches('.').into()
    } else {
        cell
    }
}

/// An answer in a few words: its one value, its one row, or how many rows.
fn comes_to(listed: &Listed, more: bool) -> String {
    let cell = |cell: &Option<Box<str>>| match cell.as_deref() {
        None => "empty".to_owned(),
        Some(text) => text
            .parse::<f64>()
            .map_or_else(|_| text.to_owned(), units::figure),
    };
    match &listed.rows[..] {
        [] => "Nothing".to_owned(),
        [row] => {
            let cells: Vec<String> = row.iter().take(CELLS).map(cell).collect();
            cells.join(" · ")
        }
        rows => {
            let count = units::count(u64::try_from(rows.len()).unwrap_or(u64::MAX), "row", "rows");
            if more { format!("Over {count}") } else { count }
        }
    }
}

/// One question, its query then, and what asking it again came to.
struct Row {
    question: SharedString,
    sql: Box<str>,
    then: Option<Came>,
    now: Option<Came>,
    /// The query written now.
    written: Option<Box<str>>,
}

impl Row {
    /// `None` until both are known, and where it couldn't be answered
    /// now: that says nothing about the answer.
    fn changed(&self) -> Option<bool> {
        match (self.then.as_ref()?, self.now.as_ref()?) {
            (_, Came::Nowhere(_)) => None,
            (then, now) => Some(then != now),
        }
    }
}

/// The page, while it is open.
#[derive(Default)]
pub(super) struct Asked {
    /// For development: asks as soon as the questions are read.
    pub(super) dev_ask: bool,
    /// `None` while the threads are read.
    rows: Option<Vec<Row>>,
    /// The row whose two answers are shown side by side.
    open: usize,
    /// Asking them; the assistant goes with it.
    asking: Option<Task<()>>,
    began: bool,
}

fn past(store: &Store, scope: Scope<'_>) -> Result<Vec<Row>, Error> {
    let asked = store.asked_before(scope, MOST)?;
    let row = |(question, sql): (Box<str>, Box<str>)| Row {
        question: question.to_string().into(),
        sql,
        then: None,
        now: None,
        written: None,
    };
    Ok(asked.into_iter().map(row).collect())
}

/// Runs `sql` as the person and records it as theirs.
async fn run(
    meaning: &WeakEntity<Meaning>,
    reader: &WeakEntity<Reader>,
    (question, sql): (&str, &str),
    cx: &mut gpui::AsyncApp,
) -> Came {
    let read = answer_of(reader, sql, None, rows::MOST, cx).await;
    let outcome: Box<str> = match &read {
        Ok(_) => "ok, asked again by the person".into(),
        Err(why) => format!("failed: {why}").into(),
    };
    meaning
        .update(cx, |meaning, cx| {
            // Owned by the store's job.
            let place = meaning.place.clone();
            let (question, sql) = (Box::<str>::from(question), Box::<str>::from(sql));
            cx.global::<Local>().send(move |store| {
                let entry = Audit {
                    scope: Scope {
                        connection: &place.label,
                        database: &place.database,
                    },
                    actor: Actor::Person,
                    surface: sequelizer_engine::Surface::Work,
                    sql: &sql,
                    question: Some(&question),
                    approved_by: None,
                    outcome: &outcome,
                };
                // The answer stands whether or not it could be noted.
                let done = store.audit(&entry);
                store.noted(done);
            });
        })
        .ok();
    Came::of(read)
}

impl Meaning {
    /// Opens it on the newest questions answered with a query.
    pub(in crate::shell) fn open_asked(&mut self, cx: &mut Context<Self>) {
        self.close_pages(cx);
        self.asked = Some(Asked::default());
        self.keep(
            |store, place| {
                let scope = Scope {
                    connection: &place.label,
                    database: &place.database,
                };
                past(store, scope)
            },
            |meaning, rows, cx| {
                if let Some(asked) = &mut meaning.asked {
                    asked.rows = Some(rows);
                    if std::mem::take(&mut asked.dev_ask) {
                        meaning.ask_again(cx);
                    }
                }
            },
            cx,
        );
        cx.notify();
    }

    fn close_asked(&mut self, cx: &mut Context<Self>) {
        self.asked = None;
        cx.notify();
    }

    /// Back to what is known, from whichever page is over it.
    pub(in crate::shell) fn close_pages(&mut self, cx: &mut Context<Self>) {
        self.past = None;
        self.reviewing = None;
        self.fitting = None;
        self.close_asked(cx);
    }

    /// Asks them, one after the other: the pressed-for work of the page.
    fn ask_again(&mut self, cx: &mut Context<Self>) {
        // An entity handle is a cheap reference.
        let (Some(like), Some(reader)) = (self.assistant.upgrade(), self.reader.clone()) else {
            return;
        };
        let Some(quiet) = Assistant::quiet(&like, cx) else {
            return;
        };
        let Some(asked) = &mut self.asked else { return };
        asked.began = true;
        asked.asking = Some(cx.spawn(async move |meaning, cx| {
            ask_all(&meaning, &quiet, &reader, cx).await;
            meaning
                .update(cx, |meaning, cx| {
                    if let Some(asked) = &mut meaning.asked {
                        asked.asking = None;
                    }
                    cx.notify();
                })
                .ok();
        }));
        cx.notify();
    }

    fn row_mut(&mut self, at: usize) -> Option<&mut Row> {
        self.asked.as_mut()?.rows.as_mut()?.get_mut(at)
    }

    /// Which answers changed, and the line that says so, once all are in.
    #[cfg(all(test, feature = "server-tests"))]
    pub(in crate::shell) fn asked_again(&self) -> Option<(Vec<Option<bool>>, String)> {
        let asked = self.asked.as_ref()?;
        let rows = asked.rows.as_ref()?;
        let done = asked.asking.is_none() && rows.iter().all(|row| row.now.is_some());
        done.then(|| (rows.iter().map(Row::changed).collect(), summary(asked)))
    }

    pub(super) fn asked_page(
        &self,
        asked: &Asked,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let muted = |words: String| div().body().text_color(rgb(palette.muted)).child(words);
        let page = div()
            .id("meaning-asked")
            .size_full()
            .overflow_y_scroll()
            .px(px(PAGE))
            .py(px(S4))
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(self.asked_head(asked, palette, cx));
        let page = match &asked.rows {
            None => page.child(muted("Reading your questions…".to_owned())),
            Some(rows) if rows.is_empty() => page.child(muted(
                "None yet. Once Converse has answered a question with figures, it can be asked again here."
                    .to_owned(),
            )),
            Some(rows) => {
                let sides = rows
                    .get(asked.open)
                    .filter(|_| asked.began)
                    .and_then(|row| self.sides(row, palette));
                page.children(sides).child(
                    card(palette).children(
                        rows.iter()
                            .enumerate()
                            .map(|(at, row)| listed(at, row, asked, palette, cx)),
                    ),
                )
            }
        };
        page.into_any_element()
    }

    fn asked_head(&self, asked: &Asked, palette: &Palette, cx: &Context<Self>) -> Div {
        let rows = asked.rows.as_deref().unwrap_or_default();
        let left = rows.iter().any(|row| row.now.is_none());
        let button = if asked.asking.is_some() {
            Some(
                Button::new("asked-stop", "Stop")
                    .icon(Icon::Stop)
                    .render(palette)
                    .on_click(cx.listener(|view, _, _, cx| {
                        if let Some(asked) = &mut view.asked {
                            asked.asking = None;
                        }
                        cx.notify();
                    })),
            )
        } else {
            // Stopped half way, it goes on from there.
            let words = if asked.began {
                "Go on"
            } else {
                "Ask them again"
            };
            (left && self.answers(cx)).then(|| {
                Button::new("asked-ask", words)
                    .icon(Icon::Sparkle)
                    .kind(Kind::Primary)
                    .render(palette)
                    .debug_selector(|| "asked-ask".to_owned())
                    .on_click(cx.listener(|view, _, _, cx| view.ask_again(cx)))
            })
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(S2))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().heading().child("Your questions, asked again"))
                    .child(
                        div()
                            .body()
                            .text_color(rgb(palette.muted))
                            .child(summary(asked)),
                    ),
            )
            .children(button)
            .child(
                Button::new("asked-close", "Done")
                    .render(palette)
                    .debug_selector(|| "asked-close".to_owned())
                    .on_click(cx.listener(|view, _, _, cx| view.close_asked(cx))),
            )
    }

    /// The two answers of a question side by side, each with its query.
    fn sides(&self, row: &Row, palette: &Palette) -> Option<Div> {
        let then = row.then.as_ref()?;
        let written = row.written.as_deref().unwrap_or_default();
        let (gone, new) = changed_lines(&row.sql, written);
        let side = |title: &'static str, came: Option<&Came>, sql: &str, marks: (&[bool], u32)| {
            let dialect = self.place.dialect;
            let lines = sql_text::lines(sql, dialect, LINES, palette);
            card(palette)
                .flex_1()
                .min_w_0()
                .p(px(S4))
                .flex()
                .flex_col()
                .gap(px(S2))
                .child(div().small().text_color(rgb(palette.muted)).child(title))
                .child(
                    div()
                        .greeting()
                        .tabular()
                        .when(title == "Before", |d| d.text_color(rgb(palette.muted)))
                        .truncate()
                        .child(came.map_or_else(|| "Asking…".into(), Came::said)),
                )
                .when(!sql.is_empty(), |d| {
                    d.child(across(
                        title,
                        div()
                            .py(px(S2))
                            .rounded(px(RADIUS))
                            .bg(rgb(palette.page))
                            .children(lines.into_iter().enumerate().map(|(at, line)| {
                                let changed = marks.0.get(at).copied().unwrap_or(false);
                                line.px(px(S3)).when(changed, |d| d.bg(rgb(marks.1)))
                            })),
                    ))
                })
                .children(
                    came.and_then(Came::why)
                        .map(|why| div().small().text_color(rgb(palette.muted)).child(why)),
                )
        };
        let marked = |marks: Vec<bool>| {
            if written.is_empty() {
                Vec::new()
            } else {
                marks
            }
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(S2))
                // A shared string: a cheap reference.
                .child(div().title().child(row.question.clone()))
                .child(
                    div()
                        .flex()
                        .gap(px(S3))
                        .child(side(
                            "Before",
                            Some(then),
                            &row.sql,
                            (&marked(gone), palette.removed),
                        ))
                        .child(side(
                            "Now",
                            row.now.as_ref(),
                            written,
                            (&marked(new), palette.added),
                        )),
                ),
        )
    }
}

async fn ask_all(
    meaning: &WeakEntity<Meaning>,
    quiet: &Entity<Assistant>,
    reader: &WeakEntity<Reader>,
    cx: &mut gpui::AsyncApp,
) {
    let assistant = quiet.downgrade();
    // Read afresh each time: the page may have been left.
    while let Ok(Some((at, question, sql))) = meaning.read_with(cx, |meaning, _| {
        let rows = meaning.asked.as_ref()?.rows.as_ref()?;
        let at = rows.iter().position(|row| row.now.is_none())?;
        let row = rows.get(at)?;
        // Owned across the waits.
        Some((at, row.question.clone(), row.sql.clone()))
    }) {
        let then = run(meaning, reader, (&question, &sql), cx).await;
        let shown = meaning.update(cx, |meaning, cx| {
            if let Some(row) = meaning.row_mut(at) {
                row.then = Some(then);
            }
            cx.notify();
        });
        if shown.is_err() {
            return;
        }
        let written = Assistant::write_for(&assistant, &question, cx).await;
        let now = match &written {
            Ok(sql) => run(meaning, reader, (&question, sql), cx).await,
            // The question's own reason, for the row.
            Err(why) => Came::Nowhere(why.clone()),
        };
        meaning
            .update(cx, |meaning, cx| {
                if let Some(row) = meaning.row_mut(at) {
                    row.now = Some(now);
                    row.written = written.ok();
                }
                if let Some(asked) = &mut meaning.asked {
                    // The first that changed is the one worth seeing.
                    let rows = asked.rows.as_deref().unwrap_or_default();
                    let first = rows.iter().position(|row| row.changed() == Some(true));
                    asked.open = first.unwrap_or(asked.open);
                }
                cx.notify();
            })
            .ok();
    }
}

/// The line under the title.
fn summary(asked: &Asked) -> String {
    let rows = asked.rows.as_deref().unwrap_or_default();
    let asked_now = rows.iter().filter(|row| row.now.is_some()).count();
    let (all, changed) = rows
        .iter()
        .filter_map(Row::changed)
        .fold((0, 0), |(all, changed), one| {
            (all + 1, changed + usize::from(one))
        });
    if !asked.began {
        return "The same words, with what is known now. Both queries run as you, read-only, and no row is sent."
            .to_owned();
    }
    if asked.asking.is_some() {
        return format!(
            "Asking {} of {}…",
            (asked_now + 1).min(rows.len()),
            rows.len()
        );
    }
    let answers = if all == 1 { "answer" } else { "answers" };
    let unsaid = match asked_now - all {
        0 => String::new(),
        unsaid => format!(" {unsaid} couldn\u{2019}t be answered now."),
    };
    format!("Same words, same model. {changed} of {all} {answers} changed.{unsaid}")
}

/// A question of the list: what it came to then, and now.
fn listed(
    at: usize,
    row: &Row,
    asked: &Asked,
    palette: &Palette,
    cx: &Context<Meaning>,
) -> Stateful<Div> {
    let changed = row.changed();
    let figure = |came: Option<&Came>, ink: u32| {
        div()
            .w(px(FIGURE))
            .flex_none()
            .truncate()
            .tabular()
            .text_color(rgb(ink))
            .children(came.map(Came::said))
    };
    let now_ink = if changed == Some(true) {
        palette.work_text
    } else {
        palette.muted
    };
    div()
        .id(("asked", at))
        .debug_selector(move || format!("asked-{at}"))
        .px(px(S4))
        .py(px(S3))
        .flex()
        .items_center()
        .gap(px(S3))
        .body()
        .when(at > 0, |d| d.border_t_1().border_color(rgb(palette.line)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .medium()
                // A shared string: a cheap reference.
                .child(row.question.clone()),
        )
        .when(asked.began, |d| {
            d.child(figure(row.then.as_ref(), palette.muted).text_right())
                .child(
                    div()
                        .w(px(ICON_SMALL))
                        .flex_none()
                        .when(row.then.is_some(), |d| {
                            d.child(icon(Icon::ChevronRight, ICON_SMALL, palette.muted))
                        }),
                )
                .child(
                    figure(row.now.as_ref(), now_ink)
                        .when(changed == Some(true), crate::theme::ty::Type::semibold),
                )
        })
        .when(row.then.is_some(), |d| {
            d.cursor_pointer()
                .when(asked.open == at, |d| d.bg(rgb(palette.hover)))
                .hover(|d| d.bg(rgb(palette.hover)))
                .on_click(cx.listener(move |view, _, _, cx| {
                    if let Some(asked) = &mut view.asked {
                        asked.open = at;
                    }
                    cx.notify();
                }))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed_of(rows: &[&[&str]]) -> Listed {
        let columns = rows.first().map_or(0, |row| row.len());
        Listed::new(
            vec!["c".into(); columns],
            rows.iter()
                .map(|row| row.iter().map(|cell| Some(Box::from(*cell))).collect())
                .collect(),
        )
    }

    fn came(rows: &[&[&str]]) -> Came {
        Came::to(listed_of(rows), false)
    }

    #[test]
    fn an_answer_is_said_in_a_few_words() {
        assert_eq!(comes_to(&listed_of(&[]), false), "Nothing");
        assert_eq!(
            comes_to(&listed_of(&[&["Cast iron pan", "12"]]), false),
            "Cast iron pan · 12"
        );
        assert_eq!(comes_to(&listed_of(&[&["1"], &["2"]]), false), "2 rows");
        assert_eq!(comes_to(&listed_of(&[&["1"], &["2"]]), true), "Over 2 rows");
    }

    #[test]
    fn answers_differ_by_their_rows_not_by_how_they_are_said() {
        let row = |then, now| Row {
            question: "q".into(),
            sql: "SELECT 1".into(),
            then: Some(then),
            now,
            written: None,
        };
        let two = || came(&[&["1"], &["2"]]);
        assert_eq!(row(two(), None).changed(), None);
        assert_eq!(row(two(), Some(two())).changed(), Some(false));
        let other = came(&[&["1"], &["3"]]);
        assert_eq!(row(two(), Some(other)).changed(), Some(true));
        let nowhere = |why: &'static str| Came::Nowhere(why.into());
        assert_eq!(row(nowhere("a"), Some(two())).changed(), Some(true));
        assert_eq!(
            row(two(), Some(nowhere("no model"))).changed(),
            None,
            "not asked is not changed"
        );
        let turned = came(&[&["2.00"], &["1.0"]]);
        assert_eq!(
            row(two(), Some(turned)).changed(),
            Some(false),
            "the same rows, in another order and another type"
        );
        assert_eq!(&*plain("1.50".into()), "1.5");
        assert_eq!(&*plain("100".into()), "100");
        assert_eq!(&*plain("v1.0".into()), "v1.0");
    }
}
