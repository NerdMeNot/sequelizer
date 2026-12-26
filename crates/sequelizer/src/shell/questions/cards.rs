//! The questions of a shelf as cards, each with its answer drawn small.
//! Answers stay in the window's memory, never on disk. Looking at the
//! page reads those in view that cost little, one after another and once
//! a window; any other waits for a press.

use std::time::SystemTime;

use gpui::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, Styled, Task, div, prelude::*,
    px, rgb,
};
use sequelizer_engine::chart::Chart;
use sequelizer_engine::question::Asks;
use sequelizer_sql::tables_in;
use sequelizer_store::Question;

use super::list::{chart_icon, seconds};
use super::reader::{MOST, OFFLINE};
use super::sheet::{Missing, Sheet};
use super::{Answered, Questions, answer_of, today};
use crate::assets::Icon;
use crate::charts::{self, Drawn, Listed};
use crate::editor::Source;
use crate::local::Local;
use crate::motion::Refresh;
use crate::shell::dashboards::tile::{LEGEND, UNDER};
use crate::theme::Palette;
use crate::theme::size::{ICON, ICON_BUTTON, PAGE, RADIUS_LARGE, S2, S3};
use crate::theme::ty::Type as _;
use crate::ui::icon;
use crate::units;

/// A card's height, the least it is wide, and the room its answer has.
const CARD: f32 = 224.;
const LEAST: f32 = 260.;
const ANSWER: f32 = 138.;
/// A line of cards with the space under it.
pub(super) const LINE: f32 = CARD + S3;
/// The most cards side by side.
const ACROSS: usize = 4;
/// The most rows its tables may hold for a question to be read unasked.
const UNASKED: u64 = 1_000_000;
/// The rows a card shows of an answer that isn't a chart.
const ROWS: usize = 3;

/// What stands on a card.
pub(super) enum Preview {
    Read {
        at: SystemTime,
        drawn: Box<Drawn>,
        /// The first rows, where they are what is shown.
        rows: Option<Box<Listed>>,
    },
    /// Read once a person says so, and why.
    Waits(SharedString),
    Failed(SharedString),
}

impl Preview {
    pub(super) fn of(question: &Question, read: Answered) -> Self {
        let Listed { columns, rows, .. } = &read.listed;
        let drawn = Box::new(Drawn::of(&read.listed, &question.look, read.before));
        let rows = matches!(drawn.chart(), Chart::Table | Chart::Pivot).then(|| {
            // The few it shows; the rest are let go.
            let few = rows.iter().take(ROWS).cloned().collect();
            Box::new(Listed::new(columns.clone(), few))
        });
        Self::Read {
            at: SystemTime::now(),
            drawn,
            rows,
        }
    }

    pub(super) fn is_offline(&self) -> bool {
        matches!(self, Self::Failed(why) if *why == OFFLINE)
    }
}

/// The one being read now.
pub(super) struct Reading {
    id: i64,
    _task: Task<()>,
}

/// How many cards stand side by side in `width`.
pub(super) fn across(width: f32) -> usize {
    let inside = PAGE.mul_add(-2., width) + S3;
    units::index_of(inside / (LEAST + S3), ACROSS).max(1)
}

/// Whether reading `sql` costs little enough to do unasked: every table it
/// reads is known, and they are small together.
fn costs_little(sql: &str, source: &Source) -> bool {
    let path: Vec<&str> = source.search_path.iter().map(|s| &**s).collect();
    let tables = tables_in(source.dialect, sql, &source.catalog, &path);
    let rows = tables.iter().try_fold(0_u64, |sum, name| {
        let rows = source.catalog.get(name)?.row_estimate?;
        Some(sum.saturating_add(rows))
    });
    !tables.is_empty() && rows.is_some_and(|rows| rows <= UNASKED)
}

impl Questions {
    fn preview(&self, id: i64) -> Option<&Preview> {
        let mut all = self.previews.iter();
        all.find(|(of, _)| *of == id).map(|(_, preview)| preview)
    }

    pub(super) fn keep_preview(&mut self, id: i64, preview: Preview) {
        self.forget_preview(id);
        self.previews.push((id, preview));
    }

    pub(super) fn forget_preview(&mut self, id: i64) {
        self.previews.retain(|(of, _)| *of != id);
    }

    #[cfg(all(test, feature = "server-tests"))]
    pub(in crate::shell) fn previewed(&self, id: i64) -> Option<bool> {
        self.preview(id)
            .map(|preview| matches!(preview, Preview::Read { .. }))
    }

    /// Reads the first of `seen` that has nothing on its card yet, unless
    /// one is being read.
    pub(super) fn read_seen(&mut self, seen: &[i64], cx: &Context<Self>) {
        // Before the catalog is read nobody can say what one costs.
        if self.previewing.is_some() || self.source.catalog.tables().is_empty() {
            return;
        }
        let next = seen.iter().find(|id| self.preview(**id).is_none());
        if let Some(id) = next {
            self.read_card(*id, false, cx);
        }
    }

    /// Reads question `id` for its card; `asked` when a person said so.
    fn read_card(&mut self, id: i64, asked: bool, cx: &Context<Self>) {
        let kept = cx
            .global::<Local>()
            .ask(move |store| store.question_asks(id).ok().flatten());
        let reader = self.reader.downgrade();
        let task = cx.spawn(async move |view, cx| {
            let asks = kept.await.flatten();
            let sql = view.update(cx, |view, cx| view.card_asks(id, asks, asked, cx));
            let answer = match sql {
                Ok(Ok((sql, before))) => {
                    answer_of(&reader, &sql, before.as_deref(), MOST, cx).await
                }
                Ok(Err(waits)) => {
                    view.update(cx, |view, cx| view.card_read(id, waits, cx))
                        .ok();
                    return;
                }
                // The window closed meanwhile.
                Err(_) => return,
            };
            view.update(cx, |view, cx| {
                let Some(question) = view.list.iter().find(|q| q.id == id) else {
                    // Deleted meanwhile.
                    view.previewing = None;
                    return;
                };
                let preview = match answer {
                    Ok(read) => Preview::of(question, read),
                    Err(why) => Preview::Failed(why),
                };
                view.card_read(id, preview, cx);
            })
            // The same.
            .ok();
        });
        self.previewing = Some(Reading { id, _task: task });
    }

    fn card_read(&mut self, id: i64, preview: Preview, cx: &mut Context<Self>) {
        self.previewing = None;
        self.keep_preview(id, preview);
        cx.notify();
    }

    /// The SQL a card asks and the period before's, or why it isn't read.
    fn card_asks(
        &self,
        id: i64,
        asks: Option<Asks>,
        asked: bool,
        cx: &Context<Self>,
    ) -> Result<(String, Option<String>), Preview> {
        let source = &self.source;
        let question = self.list.iter().find(|q| q.id == id);
        let (Some(asks), Some(question)) = (asks, question) else {
            return Err(Preview::Waits("Open it to see its answer".into()));
        };
        let sheet = Sheet::new(asks, question.look.clone()); // the sheet owns its look
        let sql = sheet
            .sql(source.dialect, today())
            .map_err(|why| match why {
                Missing::Nothing => Preview::Waits("It asks nothing yet".into()),
                Missing::Value(called) => Preview::Waits(format!("Needs {called}").into()),
                Missing::Wrong(why) => Preview::Failed(why),
            })?;
        let free = asked || (self.reader.read(cx).is_unprotected() && costs_little(&sql, source));
        if !free {
            return Err(Preview::Waits("Not read yet".into()));
        }
        let path: Vec<&str> = source.search_path.iter().map(|s| &**s).collect();
        let before = sheet
            .look
            .before
            .then(|| sheet.before(source.dialect, &source.catalog, &path, today()))
            .flatten();
        Ok((sql, before))
    }

    /// One line of cards, `across` wide whether or not it is full.
    pub(super) fn card_line(
        &self,
        ids: &[i64],
        across: usize,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let cards = ids
            .iter()
            .filter_map(|id| self.list.iter().find(|q| q.id == *id))
            .map(|question| self.card(question, palette, cx));
        div()
            .h(px(LINE))
            .w_full()
            .px(px(PAGE))
            .grid()
            .grid_cols(u16::try_from(across).unwrap_or(1))
            .gap(px(S3))
            .children(cards)
            .into_any_element()
    }

    fn card(&self, question: &Question, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let id = question.id;
        let preview = self.preview(id);
        let name = question.name.to_string();
        let group = SharedString::from(format!("card-{id}"));
        let busy = self.previewing.as_ref().is_some_and(|now| now.id == id);
        // Kept in view while there is nothing else to look at.
        let shy = !busy && matches!(preview, Some(Preview::Read { .. }));
        let refresh = Refresh::new(format!("card-refresh-{id}"), "Read it again")
            .busy(busy)
            .on_click(cx.listener(move |view, _, _, cx| {
                cx.stop_propagation();
                view.read_card(id, true, cx);
                cx.notify();
            }));
        div()
            .id(("question", id.unsigned_abs()))
            .debug_selector(move || format!("question-{name}"))
            .group(group.clone()) // a shared string
            .h(px(CARD))
            .min_w_0()
            .overflow_hidden()
            .p(px(S3))
            .flex()
            .flex_col()
            .gap(px(S2))
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(palette.line))
            .bg(rgb(palette.work))
            .cursor_pointer()
            .hover(|s| s.border_color(rgb(palette.border)))
            .child(
                div()
                    .h(px(ICON_BUTTON))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(icon(chart_icon(question.look.chart), ICON, palette.muted))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .medium()
                            .child(question.name.to_string()),
                    )
                    .when(question.starred, |d| {
                        d.child(icon(Icon::Star, 12., palette.muted))
                    })
                    .child(
                        div()
                            .when(shy, |d| d.invisible().group_hover(group, Styled::visible))
                            .child(refresh),
                    ),
            )
            .child(
                div()
                    .h(px(ANSWER))
                    .flex_none()
                    .overflow_hidden()
                    .child(answer(question, preview, palette)),
            )
            .child(
                div()
                    .caption()
                    .truncate()
                    .text_color(rgb(palette.muted))
                    .child(self.said_under(question, preview, cx)),
            )
            .on_click(cx.listener(move |view, _, _, cx| view.show(id, cx)))
            .into_any_element()
    }

    /// When it was read, its filters, and the dashboards it is on.
    fn said_under(
        &self,
        question: &Question,
        preview: Option<&Preview>,
        cx: &Context<Self>,
    ) -> String {
        let now = seconds(SystemTime::now());
        let read = match preview {
            Some(Preview::Read { at, .. }) => format!("Read {}", units::ago(now, seconds(*at))),
            _ => question.ran_at.map_or_else(
                || "Never opened".to_owned(),
                |at| format!("Last opened {}", units::ago(now, seconds(at))),
            ),
        };
        let filters = match &*question.filters {
            [] => None,
            [one] => Some(format!("Filter: {one}")),
            more => Some(format!("Filters: {}", more.join(", "))),
        };
        let view = self.dashboards.as_ref().and_then(gpui::WeakEntity::upgrade);
        let boards = view.and_then(|view| {
            let on = view.read(cx).with_question(question.id);
            let names: Vec<&str> = on.map(|d| &*d.board.name).collect();
            (!names.is_empty()).then(|| format!("on {}", names.join(", ")))
        });
        let parts: Vec<String> = [Some(read), filters, boards]
            .into_iter()
            .flatten()
            .collect();
        parts.join(" \u{b7} ")
    }
}

/// The answer, small, or what stands in its place.
fn answer(question: &Question, preview: Option<&Preview>, palette: &Palette) -> AnyElement {
    let said = |words: SharedString, ink: u32| {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .small()
            .text_color(rgb(ink))
            .child(div().max_h_full().overflow_hidden().child(words))
            .into_any_element()
    };
    match preview {
        None => div().into_any_element(),
        // Cheap shared strings.
        Some(Preview::Waits(why)) => said(why.clone(), palette.muted),
        Some(Preview::Failed(why)) => said(why.clone(), palette.danger),
        Some(Preview::Read { drawn, rows, .. }) => {
            let id = format!("card-{}", question.id);
            match rows {
                Some(rows) if rows.rows.is_empty() => said("No rows".into(), palette.muted),
                Some(rows) => {
                    charts::first_rows(&id, rows, ROWS, &charts::Ways::default(), palette)
                }
                None => {
                    let under = match drawn.chart() {
                        // Nothing is written under these.
                        Chart::Bars | Chart::Figure | Chart::Goal => 0.,
                        _ if drawn.series() > 1 => UNDER + LEGEND,
                        _ => UNDER,
                    };
                    drawn
                        .on_tile(&id, &question.name, ANSWER - under, None, palette)
                        .unwrap_or_else(|| said("No rows".into(), palette.muted))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn as_many_cards_as_fit_stand_side_by_side() {
        assert_eq!(across(300.), 1);
        assert_eq!(across(PAGE * 2. + LEAST * 2. + S3), 2);
        assert_eq!(across(960.), 3);
        assert_eq!(across(4_000.), ACROSS);
        assert_eq!(across(0.), 1, "never none");
    }
}
