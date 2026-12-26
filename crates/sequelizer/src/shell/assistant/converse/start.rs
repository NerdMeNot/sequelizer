//! The cards under a new conversation's question box: four ways to begin,
//! each from something this database already has. What it lacks (nothing
//! saved yet, no dashboard) gives its place to a question on the tables.

use gpui::{Context, Div, SharedString, Window, div, prelude::*, px, rgb};
use sequelizer_context::Catalog;
use sequelizer_engine::Dialect;
use sequelizer_engine::filter::Family;
use sequelizer_sql::begin::Begin;

use super::super::AssistantEvent;
use super::{ConverseEvent, ConverseView};
use crate::assets::Icon;
use crate::theme::Palette;
use crate::theme::size::{HAIR, ICON, RADIUS_LARGE, S2, S3};
use crate::theme::ty::Type as _;
use crate::ui::icon;
use crate::units;

/// How many are offered.
const CARDS: usize = 4;

/// How many of them are about the busiest table.
const TELLING: usize = 2;

/// What pressing a card does.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Begins {
    /// Asks this.
    Ask(SharedString),
    /// The question box is then about this saved question.
    GoOn(i64),
    /// Picks a tile of the dashboard with this name.
    Tile(SharedString),
    /// Puts what Monitor sees now in the question box.
    Slow,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Start {
    mark: Icon,
    title: SharedString,
    detail: SharedString,
    begins: Begins,
}

/// The busiest table, asked about as it is read most: how many a day,
/// where its rows have a time.
fn busiest(catalog: &Catalog, dialect: Dialect) -> Option<Start> {
    let table = catalog
        .tables()
        .iter()
        .max_by_key(|table| (table.uses, table.row_estimate))?;
    let named = table.name.table.replace('_', " ");
    let timed = table
        .columns
        .iter()
        .any(|column| Family::of(&column.type_name) == Family::Time);
    let title = SharedString::from(if timed {
        format!("How many {named} a day this month?")
    } else {
        format!("How many {named} are there?")
    });
    let most = if table.uses > 0 { "busiest" } else { "largest" };
    Some(Start {
        mark: Icon::Bars,
        // Cheap shared strings.
        begins: Begins::Ask(title.clone()),
        title,
        detail: format!(
            "From {}, your {most} table",
            dialect.called(&table.name.schema, &table.name.table)
        )
        .into(),
    })
}

fn on_the_tables(question: SharedString) -> Start {
    Start {
        mark: Icon::Chat,
        begins: Begins::Ask(question.clone()), // a cheap shared string
        title: question,
        detail: "From the tables here".into(),
    }
}

/// What these tables are about, a card each.
fn telling(begins: &[Begin], dialect: Dialect) -> Vec<Start> {
    let cards = begins.iter().flat_map(|begin| {
        let from = begin.table();
        let from = dialect.called(&from.schema, &from.table);
        let from = SharedString::from(format!("From {from}"));
        let asked = begin.asked().into_iter().take(TELLING);
        asked.map(move |question| Start {
            mark: Icon::Bars,
            detail: SharedString::clone(&from), // a cheap reference
            ..on_the_tables(question.into())
        })
    });
    cards.collect()
}

impl ConverseView {
    fn starts(&self, cx: &Context<Self>) -> Vec<Start> {
        let assistant = self.assistant.read(cx);
        let general = assistant.first_questions().into_iter().map(on_the_tables);
        // About a query: what else its tables can answer, then the query.
        if let Some(about) = assistant.about_next() {
            let begins = self.questions.read(cx).begins_about(&about.sql, cx);
            let query = ["Explain this query", "How could it be faster?"];
            let query = query.map(|question| Start {
                detail: format!("About {}", about.name).into(),
                ..on_the_tables(question.into())
            });
            return telling(&begins, assistant.dialect())
                .into_iter()
                .chain(query)
                .collect();
        }
        // Something is added already: what can be asked of that.
        if !assistant.attached.is_empty() {
            return general
                .map(|start| Start {
                    detail: "About what you added".into(),
                    ..start
                })
                .collect();
        }
        let questions = self.questions.read(cx).all().iter();
        let newest = questions.max_by_key(|q| q.ran_at.unwrap_or(q.created_at));
        let question = newest.map(|newest| Start {
            mark: Icon::Question,
            title: format!("Go on from \u{201c}{}\u{201d}", newest.name).into(),
            detail: "A question you saved".into(),
            begins: Begins::GoOn(newest.id),
        });
        let view = self.dashboards.read(cx);
        let tile = view.tiles(cx).next().map(|(dashboard, ..)| {
            let tiles = view.tiles(cx).filter(|(d, ..)| d.id == dashboard.id);
            let tiles = u64::try_from(tiles.count()).unwrap_or(u64::MAX);
            let name = SharedString::from(dashboard.board.name.to_string());
            Start {
                mark: Icon::Overview,
                title: format!("Ask about a tile on {name}").into(),
                detail: format!("Your dashboard, {}", units::count(tiles, "tile", "tiles")).into(),
                begins: Begins::Tile(name),
            }
        });
        let slow = assistant.place.is_some().then(|| Start {
            mark: Icon::Pulse,
            title: "What is slow right now?".into(),
            detail: "From Monitor".into(),
            begins: Begins::Slow,
        });
        // What the busiest table is about; one that says too little is asked
        // how many it holds.
        let begins = self.questions.read(cx).begins(1, cx);
        let telling = telling(&begins, assistant.dialect());
        let counted = telling
            .is_empty()
            .then(|| busiest(&assistant.catalog, assistant.dialect()));
        let own: Vec<Start> = telling
            .into_iter()
            .chain(counted.flatten())
            .chain(question)
            .chain(tile)
            .chain(slow)
            .collect();
        let room = CARDS.saturating_sub(own.len());
        let all = own.into_iter().chain(general.take(room));
        all.take(CARDS).collect()
    }

    fn begin(&mut self, begins: &Begins, window: &mut Window, cx: &mut Context<Self>) {
        match begins {
            Begins::Ask(question) => self.assistant.update(cx, |_, cx| {
                cx.emit(AssistantEvent::Ask(question.as_ref().into()));
            }),
            Begins::GoOn(id) => self.go_on_from(*id, window, cx),
            Begins::Tile(on) => self.find(on, window, cx),
            Begins::Slow => cx.emit(ConverseEvent::Slow),
        }
    }

    /// Two and two, under the question box.
    pub(super) fn starting(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let hover = palette.hover;
        let cards: Vec<_> = self
            .starts(cx)
            .into_iter()
            .enumerate()
            .map(|(at, start)| {
                let begins = start.begins;
                div()
                    .id(("converse-starter", at))
                    .debug_selector(move || format!("converse-starter-{at}"))
                    .flex_1()
                    .min_w_0()
                    .px(px(S3))
                    .py(px(S3))
                    .flex()
                    .items_start()
                    .gap(px(S3))
                    .rounded(px(RADIUS_LARGE))
                    .border_1()
                    .border_color(rgb(palette.line))
                    .bg(rgb(palette.work))
                    .cursor_pointer()
                    .hover(move |s| s.bg(rgb(hover)))
                    .child(
                        div()
                            .pt(px(HAIR))
                            .child(icon(start.mark, ICON, palette.muted)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().medium().line_clamp(2).child(start.title))
                            .child(
                                div()
                                    .small()
                                    .truncate()
                                    .text_color(rgb(palette.muted))
                                    .child(start.detail),
                            ),
                    )
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.begin(&begins, window, cx);
                    }))
            })
            .collect();
        let gap = S2 + 2.;
        let mut cards = cards.into_iter();
        let pairs = std::iter::from_fn(|| {
            let first = cards.next()?;
            let second = cards.next();
            let alone = second.is_none();
            Some(
                div()
                    .flex()
                    .gap(px(gap))
                    .child(first)
                    .children(second)
                    // One alone keeps its half.
                    .when(alone, |d| d.child(div().flex_1())),
            )
        });
        div().flex().flex_col().gap(px(gap)).children(pairs)
    }
}
