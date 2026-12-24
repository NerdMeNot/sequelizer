//! A question that can't be answered here because this environment
//! doesn't have a table or column it reads, though another does: which,
//! where it is, and the way to see it there. Found from the catalogs last
//! read on this Mac, only once the server refused the question.

use gpui::{
    AnyElement, App, Context, IntoElement, ParentElement, SharedString, Styled, div, prelude::*,
    px, rgb,
};
use sequelizer_context::Name;
use sequelizer_sql::absent;
use sequelizer_store::{SavedConnection, Store};

use super::{Open, Questions, QuestionsEvent};
use crate::assets::Icon;
use crate::editor::Source;
use crate::local::Local;
use crate::shell::meaning::renamed::others;
use crate::sql_text;
use crate::theme::Palette;
use crate::theme::size::{RADIUS_LARGE, S1, S2, S4, S6};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind};

/// The page's column, and the most lines of SQL it shows.
const WIDE: f32 = 520.;
const LINES: usize = 12;

/// What a question reads that isn't on this environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::shell) struct Absent {
    table: Name,
    /// `None` where the whole table is missing.
    column: Option<Box<str>>,
    /// This environment, and those that have it, in pipeline order.
    here: Box<str>,
    on: Vec<Box<str>>,
    /// Where to see it: the nearest before this one, else the first.
    at: SavedConnection,
}

impl Absent {
    const fn kind(&self) -> &'static str {
        if self.column.is_some() {
            "column"
        } else {
            "table"
        }
    }

    fn title(&self) -> String {
        format!("{} doesn\u{2019}t have this {}", self.here, self.kind())
    }

    /// `sales.refunds.approved_by`.
    fn path(&self) -> String {
        self.column.as_ref().map_or_else(
            || self.table.to_string(),
            |column| format!("{}.{column}", self.table),
        )
    }

    fn there(&self) -> String {
        match self.on.split_last() {
            Some((last, [])) => last.to_string(),
            Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
            None => String::new(),
        }
    }

    /// In a sentence, for a tile.
    pub(in crate::shell) fn said(&self) -> SharedString {
        format!(
            "{} doesn\u{2019}t have {}, which is on {}.",
            self.here,
            self.path(),
            self.there()
        )
        .into()
    }
}

/// What `sql`, refused by the server for `reason`, reads that the saved
/// connection `id`'s environment lacks and another of the database's has.
fn find(
    store: &Store,
    id: i64,
    source: &Source,
    (sql, reason): (&str, &str),
) -> Result<Option<Absent>, sequelizer_store::Error> {
    let saved = store.connections()?;
    let Some(own) = saved.into_iter().find(|c| c.id == id) else {
        return Ok(None);
    };
    let path: Vec<&str> = source.search_path.iter().map(|s| &**s).collect();
    let others = others(store, own.group.id, &own.environment)?;
    let lacks = |catalog| {
        let all = absent(source.dialect, sql, (&source.catalog, catalog), &path);
        // The server names what it didn't find, whatever its language.
        all.into_iter()
            .find(|(table, column)| reason.contains(column.as_deref().unwrap_or(&table.table)))
    };
    let Some((table, column)) = others.iter().find_map(|other| lacks(&other.catalog)) else {
        return Ok(None);
    };
    let has: Vec<_> = others
        .into_iter()
        .filter(|other| {
            other.catalog.get(&table).is_some_and(|there| {
                column
                    .as_ref()
                    .is_none_or(|column| there.columns.iter().any(|c| c.name == *column))
            })
        })
        .collect();
    // Copied: each is named beside the one shown.
    let on = has.iter().map(|other| other.name.clone()).collect();
    let nearest = has.iter().rposition(|other| !other.later).unwrap_or(0);
    Ok(has.into_iter().nth(nearest).map(|other| Absent {
        table,
        column,
        here: own.environment.name,
        on,
        at: other.saved,
    }))
}

/// Looks for what a refused question reads that isn't on the environment
/// of the saved connection `id`. Nothing is asked of any database.
pub(in crate::shell) async fn look(
    id: Option<i64>,
    source: Source,
    sql: &str,
    reason: &SharedString,
    cx: &gpui::AsyncApp,
) -> Option<Absent> {
    let id = id?;
    // The store's job owns what it reads.
    let (sql, reason) = (Box::<str>::from(sql), reason.clone());
    let asked = cx.update(|cx: &mut App| {
        cx.global::<Local>()
            .ask(move |store| find(store, id, &source, (&sql, &reason)))
    });
    // Not known, the server's own reason is shown.
    asked.await?.ok()?
}

impl Questions {
    /// In the answer's place: what is missing, the SQL, and where it can
    /// be seen.
    pub(super) fn absent(
        &self,
        open: &Open,
        absent: &Absent,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let dialect = self.source.dialect;
        // The press's own copy; one not kept has nothing to show there.
        let there = open
            .kept
            .as_ref()
            .map(|question| (question.id, absent.at.clone()));
        let on = absent.at.environment.name.clone();
        div()
            .debug_selector(|| "question-absent".to_owned())
            .w_full()
            .max_w(px(WIDE))
            .mx_auto()
            .py(px(S6 * 2.))
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(div().title().child(absent.title()))
            .child(sentence(absent, palette))
            .child(
                div()
                    .id("absent-sql")
                    .p(px(S4))
                    .rounded(px(RADIUS_LARGE))
                    .border_1()
                    .border_color(rgb(palette.line))
                    .overflow_x_scroll()
                    .children(sql_text::lines(
                        &open.sheet.asks.sql,
                        dialect,
                        LINES,
                        palette,
                    )),
            )
            .child(
                div()
                    .flex()
                    .gap(px(S2))
                    .children(there.map(|(id, saved)| {
                        Button::new("absent-there", format!("Show it on {on}"))
                            .kind(Kind::Primary)
                            .icon(Icon::Play)
                            .render(palette)
                            .debug_selector(|| "absent-there".to_owned())
                            .on_click(cx.listener(move |_, _, _, cx| {
                                // Each press sends its own.
                                cx.emit(QuestionsEvent::Elsewhere(id, Box::new(saved.clone())));
                            }))
                    }))
                    .child(
                        Button::new("absent-again", format!("Read {} again", absent.here))
                            .render(palette)
                            .debug_selector(|| "absent-again".to_owned())
                            .on_click(cx.listener(|view, _, _, cx| view.run(cx))),
                    ),
            )
            .into_any_element()
    }
}

/// What it reads and where that is, the name set as code in the line.
fn sentence(absent: &Absent, palette: &Palette) -> impl IntoElement {
    let rest = format!(
        "which is on {}. If the {} arrives, this works here with nothing to change.",
        absent.there(),
        absent.kind(),
    );
    let word = |word: &str| div().child(word.to_owned());
    div()
        .flex()
        .flex_wrap()
        .gap_x(px(S1))
        .text_color(rgb(palette.muted))
        .children("It reads".split(' ').map(word))
        .child(
            div()
                .mono()
                .text_color(rgb(palette.work_text))
                .child(format!("{},", absent.path())),
        )
        .children(rest.split(' ').map(word).collect::<Vec<_>>())
}
