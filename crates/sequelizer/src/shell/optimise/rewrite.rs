//! A query written another way: by the AI where it is on, or by the
//! person in Query; then both run beside each other where nothing depends
//! on it, and their rows held together.

use gpui::{
    AnyElement, ClipboardItem, Context, Div, IntoElement, ParentElement, SharedString, Styled,
    Task, WeakEntity, div, prelude::*, px, rgb,
};
use sequelizer_engine::Dialect;
use sequelizer_engine::optimise::{
    Comparison, Facts, Finding, Helped, Hidden, Same, Scan, What, median, time_said,
};

use super::finding::{bar, figure, sql_block};
use super::given::{Then, missing};
use super::ground::{connect, ground};
use super::page::card_head;
use super::trial::check_row;
use super::{ForQuery, Optimise, OptimiseEvent};
use crate::assets::Icon;
use crate::shell::assistant::edit;
use crate::shell::flat::card;
use crate::shell::plan::whole;
use crate::shell::questions::Faster;
use crate::sideways::across;
use crate::theme::Palette;
use crate::theme::size::{ICON, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, icon};
use crate::{sql_text, units};

/// Another version of a finding's query, and how it holds up.
pub(super) struct Rewrite {
    /// Empty until it is written.
    pub sql: Box<str>,
    pub by_ai: bool,
    pub stage: Stage,
    /// The question that asks it, and would ask it this way.
    question: Option<Faster>,
    _task: Option<Task<()>>,
}

pub(super) enum Stage {
    Writing,
    /// Written, with nowhere to compare it.
    Written,
    Comparing(SharedString),
    Compared(SharedString, Vec<Comparison>),
    Failed(SharedString),
}

impl Rewrite {
    fn compared(&self) -> Option<(&SharedString, &[Comparison])> {
        match &self.stage {
            Stage::Compared(on, rows) => Some((on, rows)),
            _ => None,
        }
    }

    fn same(&self) -> bool {
        self.compared().is_some_and(|(_, rows)| {
            !rows.is_empty() && rows.iter().all(|row| row.same == Same::Yes)
        })
    }
}

impl Rewrite {
    /// The same rows, sooner.
    pub(super) fn is_faster(&self) -> bool {
        let (before, now) = times(self.compared().map_or(&[], |(_, rows)| rows));
        self.same() && now < before
    }
}

/// What the AI is asked for.
fn instruction(hidden: &Hidden) -> String {
    format!(
        "Write this query another way, so that it returns exactly the same rows but the index on \
         {column} can be used. Now {expression} hides the column from it: compare {column} itself \
         instead, with a start and an end that are worked out from the same parameter. Keep $1, \
         $2 and the rest with their numbers and types, and add none. Change nothing else.",
        column = hidden.column,
        expression = hidden.expression
    )
}

/// The middle of what each run took, as it was and as it is now.
fn times(rows: &[Comparison]) -> (f64, f64) {
    let of = |ms: fn(&Comparison) -> f64| median(&rows.iter().map(ms).collect::<Vec<_>>());
    (of(|row| row.before_ms), of(|row| row.now_ms))
}

impl Optimise {
    /// `key`'s query as the server knows it, and its other version.
    pub(super) fn both_ways(&self, key: &str) -> Option<(Box<str>, Box<str>)> {
        let (finding, facts) = self.case(key)?;
        let query = facts.query(finding.helps()?.query)?;
        // The search's own: it ends on the store's thread.
        Some((query.sql.clone(), self.rewrite(key)?.sql.clone()))
    }

    /// `question` asks `key`'s query, and could ask it as `written`.
    pub(super) fn asked_by(
        &mut self,
        key: &str,
        written: &str,
        question: Faster,
        cx: &mut Context<Self>,
    ) {
        let mut rewrites = self.rewrites.iter_mut();
        let found = rewrites.find(|(of, rewrite)| of == key && &*rewrite.sql == written);
        if let Some((_, rewrite)) = found {
            rewrite.question = Some(question);
            cx.notify();
        }
    }

    /// Has the question that asks it take the faster version.
    fn use_in_question(&mut self, key: &str, cx: &mut Context<Self>) {
        let mut rewrites = self.rewrites.iter_mut();
        let Some((_, rewrite)) = rewrites.find(|(of, _)| of == key) else {
            return;
        };
        let said = rewrite.compared().map_or_else(String::new, |(_, rows)| {
            let (before, now) = times(rows);
            let (before, now) = (time_said(before), time_said(now));
            format!("Written another way: {before} became {now}")
        });
        if let Some(question) = rewrite.question.take() {
            cx.emit(OptimiseEvent::Use(Box::new(question), key.into(), said));
        }
        cx.notify();
    }

    pub(super) fn rewrite(&self, key: &str) -> Option<&Rewrite> {
        let mut rewrites = self.rewrites.iter();
        rewrites
            .find(|(of, _)| of == key)
            .map(|(_, rewrite)| rewrite)
    }

    /// Compared, and every row was the same.
    pub(super) fn rewritten_the_same(&self, key: &str) -> bool {
        self.rewrite(key).is_some_and(Rewrite::same)
    }

    fn set_rewrite(&mut self, key: &str, rewrite: Rewrite, cx: &mut Context<Self>) {
        self.rewrites.retain(|(of, _)| of != key);
        self.rewrites.push((key.to_owned(), rewrite));
        cx.notify();
    }

    /// Asks the AI for another version, then compares it.
    pub(super) fn write_it(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some((finding, facts)) = self.case(key) else {
            return;
        };
        let What::Hidden { hidden, helped } = &finding.what else {
            return;
        };
        let Some((query, place)) = facts.query(helped.query).zip(self.place.as_ref()) else {
            return;
        };
        let asking = edit::rewritten(
            place.clone(), // the asking outlives this borrow
            std::sync::Arc::clone(&self.catalog),
            query.sql.clone(),
            instruction(hidden).into(),
            cx,
        );
        let of = key.to_owned();
        let task = cx.spawn(async move |view, cx| {
            let written = asking.await;
            view.update(cx, |view, cx| match written {
                Ok(sql) => view.compare_with(&of, &sql, true, cx),
                Err(why) => view.set_rewrite(
                    &of,
                    Rewrite {
                        sql: Box::default(),
                        by_ai: true,
                        stage: Stage::Failed(why.into()),
                        question: None,
                        _task: None,
                    },
                    cx,
                ),
            })
            // The window closed meanwhile.
            .ok();
        });
        let writing = Rewrite {
            sql: Box::default(),
            by_ai: true,
            stage: Stage::Writing,
            question: None,
            _task: Some(task),
        };
        self.set_rewrite(key, writing, cx);
    }

    /// Runs `sql` beside `key`'s query, where nothing depends on it.
    pub(in crate::shell) fn compare_with(
        &mut self,
        key: &str,
        sql: &str,
        by_ai: bool,
        cx: &mut Context<Self>,
    ) {
        let sql = super::laid_out(self.dialect(), sql);
        let query = self.case(key).and_then(|(finding, facts)| {
            facts.query(finding.helps()?.query).cloned() // the run's own
        });
        let ground = self
            .place
            .as_ref()
            .and_then(|place| Some((ground(place, &self.siblings)?, place)));
        let (Some(mut query), Some((ground, place))) = (query, ground) else {
            let written = Rewrite {
                sql,
                by_ai,
                stage: Stage::Written,
                question: None,
                _task: None,
            };
            self.set_rewrite(key, written, cx);
            return;
        };
        query.given = self.given(key);
        let opening = connect(&ground, place, cx);
        let (of, rewritten) = (key.to_owned(), sql.clone()); // the task's own
        let on = ground.name.clone(); // a cheap shared string
        let task = cx.spawn(async move |view, cx| {
            let compared = match opening.await {
                Ok(connection) => connection
                    .compare_rewrite(query, &rewritten)
                    .await
                    .map_err(|error| (missing(&error), error.to_string())),
                Err(why) => Err((None, why.to_string())),
            };
            view.update(cx, |view, cx| {
                let outcome = match &compared {
                    Ok(rows) => format!("compared read-only with {} sets of values", rows.len()),
                    Err((_, why)) => format!("error: {why}"),
                };
                cx.emit(OptimiseEvent::Tried {
                    on: ground.saved,
                    sql: rewritten.into(),
                    outcome,
                });
                let found = view.rewrites.iter_mut().find(|(key, _)| *key == of);
                let Some((_, rewrite)) = found else {
                    return;
                };
                match compared {
                    Ok(rows) => {
                        rewrite.stage = Stage::Compared(ground.name, rows);
                        if rewrite.is_faster() {
                            cx.emit(OptimiseEvent::Faster(of.into()));
                        }
                    }
                    Err((Some(missing), _)) => {
                        rewrite.stage = Stage::Written;
                        let then = Then::Compare {
                            sql: rewrite.sql.clone(), // compared again as it is
                            by_ai: rewrite.by_ai,
                        };
                        view.ask_what(of, missing, then, cx);
                    }
                    Err((None, why)) => rewrite.stage = Stage::Failed(why.into()),
                }
                cx.notify();
            })
            // The window closed meanwhile.
            .ok();
        });
        let comparing = Rewrite {
            sql,
            by_ai,
            stage: Stage::Comparing(on),
            question: None,
            _task: Some(task),
        };
        self.set_rewrite(key, comparing, cx);
    }

    /// The query as it is, and once there is one, the other version
    /// beside it with what comparing them showed.
    pub(super) fn rewrite_card(
        &self,
        key: &str,
        finding: &Finding,
        facts: &Facts,
        helped: &Helped,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(query) = facts.query(helped.query) else {
            return div().into_any_element();
        };
        let rewrite = self.rewrite(key);
        let written = rewrite.filter(|rewrite| !rewrite.sql.is_empty());
        let compared = written.and_then(Rewrite::compared);
        let (before, now) = compared.map_or((None, None), |(_, rows)| {
            let (before, now) = times(rows);
            (Some(before), Some(now))
        });
        let ms = before.unwrap_or(helped.now_ms);
        let dialect = self.dialect();
        let first = version(
            dialect,
            "Now",
            (ms > 0.).then_some(ms),
            palette.danger,
            &query.sql,
            written.map(|w| (&*w.sql, palette.removed)),
            palette,
        );
        let table = facts.table(&finding.schema, &finding.table);
        let kept = query.scans.iter().find(|scan| !scan.hidden.is_empty());
        let versions = match written {
            None => {
                let bars = table.zip(kept);
                let bars = bars.map(|(table, scan)| reads_and_needs(table.rows, scan, palette));
                first.children(bars).into_any_element()
            }
            Some(written) => {
                let by = if written.by_ai {
                    "Rewritten by AI"
                } else {
                    "Your version"
                };
                let tint = (&*query.sql, palette.added);
                let second = version(
                    dialect,
                    by,
                    now,
                    palette.ok,
                    &written.sql,
                    Some(tint),
                    palette,
                );
                div()
                    .flex()
                    .gap(px(S3))
                    .items_start()
                    .child(first.flex_1().min_w_0())
                    .child(second.flex_1().min_w_0())
                    .into_any_element()
            }
        };
        let asked = (helped.now_ms > 0.).then(|| {
            let times = units::grouped(whole(helped.calls_a_day));
            div()
                .flex()
                .gap(px(S3))
                .child(figure(
                    "Now",
                    &time_said(helped.now_ms),
                    "each time",
                    palette.work_text,
                    palette,
                ))
                .child(figure(
                    "Asked for",
                    &times,
                    "times a day",
                    palette.work_text,
                    palette,
                ))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(versions)
            .child(match self.asking_card(key, cx.weak_entity(), palette) {
                Some(asking) => asking,
                None => div()
                    .children(rewrite.map(|rewrite| stage_card(rewrite, palette)))
                    .into_any_element(),
            })
            .children(asked.filter(|_| written.is_none()))
            .child(self.ways(key, finding, &query.sql, palette, cx))
            .into_any_element()
    }

    /// What can be done about it: have it written, write it, or take the
    /// version there is.
    fn ways(
        &self,
        key: &str,
        finding: &Finding,
        query: &str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let rewrite = self.rewrite(key);
        let busy = rewrite.is_some_and(|r| matches!(r.stage, Stage::Writing | Stage::Comparing(_)));
        let written = rewrite.filter(|rewrite| !rewrite.sql.is_empty());
        let ai = self.ai_on(cx);
        let of = key.to_owned(); // each press's own
        let ask = ai.then(|| {
            let label = if written.is_some() {
                "Write it again"
            } else {
                "Write it with AI"
            };
            Button::new("rewrite-ai", label)
                .kind(if written.is_some() {
                    Kind::Secondary
                } else {
                    Kind::Primary
                })
                .disabled(busy)
                .render(palette)
                .debug_selector(|| "rewrite-ai".to_owned())
                .on_click(cx.listener(move |view, _, _, cx| view.write_it(&of, cx)))
        });
        let sql: Box<str> = written.map_or(query, |written| &written.sql).into();
        let copied = written.map(|written| {
            let sql = written.sql.to_string();
            Button::new("rewrite-copy", "Copy it")
                .icon(Icon::Copy)
                .render(palette)
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(sql.clone())); // pressed again
                })
        });
        let (of, title) = (key.to_owned(), SharedString::from(finding.title()));
        let open = Button::new("rewrite-open", "Open in Query")
            .kind(if ai || rewrite.is_some_and(|r| r.question.is_some()) {
                Kind::Secondary
            } else {
                Kind::Primary
            })
            .icon(Icon::Code)
            .render(palette)
            .debug_selector(|| "rewrite-open".to_owned())
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(OptimiseEvent::Open(Box::new(ForQuery {
                    sql: sql.to_string(),
                    title: title.clone(), // a cheap shared string
                    note: "Write it another way, then press Compare. $1 and the like stay: they \
                           are given values the table holds."
                        .into(),
                    table: None,
                    makes: None,
                    rewrites: Some(of.clone()), // may be pressed again
                })));
            }));
        let of_answer = self.answer.as_ref().is_some_and(|answer| answer.is(key));
        let question = rewrite.and_then(|rewrite| rewrite.question.as_ref());
        let take = question.map(|_| {
            let of = key.to_owned(); // each press's own
            Button::new("use-in-question", "Use it in the question")
                .kind(Kind::Primary)
                .render(palette)
                .debug_selector(|| "use-in-question".to_owned())
                .on_click(cx.listener(move |view, _, _, cx| view.use_in_question(&of, cx)))
        });
        let said: SharedString = if let Some(question) = question {
            format!("The question \u{201c}{}\u{201d} asks this.", question.name).into()
        } else if of_answer && rewrite.is_some_and(Rewrite::is_faster) {
            "Take it back to the conversation, or change it in Query.".into()
        } else if written.is_some() {
            "Change it where it is sent from: the app, a report or a question.".into()
        } else {
            "Write your version there, then press Compare: Sequelizer checks both give the same rows.".into()
        };
        div()
            .flex()
            .items_center()
            .gap(px(S2))
            .children(take)
            .children(ask)
            .child(open)
            .children(copied)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pl(px(S1))
                    .text_color(rgb(palette.muted))
                    .child(said),
            )
    }

    /// Under the editor of a tab that rewrites `key`: both versions, for
    /// each set of values.
    pub(in crate::shell) fn compared_panel(
        &self,
        key: &str,
        this: WeakEntity<Self>,
        palette: &Palette,
    ) -> Option<AnyElement> {
        let rewrite = self.rewrite(key)?;
        let asking = self.asking_card(key, this, palette);
        let body = match (&rewrite.stage, asking) {
            (_, Some(asking)) => div().p(px(S4)).child(asking),
            (Stage::Compared(on, rows), None) => comparison(on, rows, palette),
            _ => div().p(px(S4)).child(stage_card(rewrite, palette)),
        };
        Some(
            div()
                .id("compared")
                .debug_selector(|| "compared".to_owned())
                .size_full()
                .overflow_y_scroll()
                .bg(rgb(palette.work))
                .child(body)
                .into_any_element(),
        )
    }

    /// Whether `key`'s versions were compared, and how many rows of
    /// values agreed: for tests.
    #[cfg(all(test, feature = "server-tests"))]
    pub(in crate::shell) fn agreed(&self, key: &str) -> Option<(usize, usize)> {
        let (_, rows) = self.rewrite(key)?.compared()?;
        let same = rows.iter().filter(|row| row.same == Same::Yes).count();
        Some((same, rows.len()))
    }
}

/// How many of a table's rows are read, over how many are needed.
fn reads_and_needs(rows: u64, scan: &Scan, palette: &Palette) -> Div {
    div()
        .p(px(S4))
        .border_t_1()
        .border_color(rgb(palette.line))
        .flex()
        .flex_col()
        .gap(px(S2))
        .child(bar("Reads", rows, rows, palette.red, palette))
        .child(bar("Needs", whole(scan.kept), rows, palette.ok, palette))
}

/// One version: its name, what it takes, and its SQL with the lines the
/// `other` hasn't got tinted.
fn version(
    dialect: Dialect,
    name: &'static str,
    ms: Option<f64>,
    ink: u32,
    sql: &str,
    other: Option<(&str, u32)>,
    palette: &Palette,
) -> Div {
    let block = match other {
        None => sql_block(dialect, sql, palette),
        Some((other, tint)) => {
            let theirs: Vec<&str> = other.lines().map(str::trim).collect();
            let lines = sql_text::lines(sql, dialect, usize::MAX, palette);
            let lines = lines.into_iter().zip(sql.lines()).map(|(drawn, line)| {
                let new = !theirs.contains(&line.trim());
                drawn.px(px(S4)).when(new, |d| d.bg(rgb(tint)))
            });
            across(name, div().py(px(S3)).children(lines)).into_any_element()
        }
    };
    card(palette)
        .child(
            div()
                .px(px(S4))
                .py(px(S3))
                .flex()
                .items_center()
                .border_b_1()
                .border_color(rgb(palette.line))
                .child(div().flex_1().semibold().child(name))
                .children(ms.map(|ms| {
                    div()
                        .semibold()
                        .tabular()
                        .text_color(rgb(ink))
                        .child(time_said(ms))
                })),
        )
        .child(block)
}

/// How the other version is getting on, or what comparing it showed.
fn stage_card(rewrite: &Rewrite, palette: &Palette) -> Div {
    let line = |which: Option<(Icon, u32)>, said: SharedString| {
        card(palette)
            .p(px(S4))
            .flex()
            .items_center()
            .gap(px(S3))
            .children(which.map(|(which, ink)| icon(which, ICON, ink)))
            .child(div().flex_1().min_w_0().child(said))
    };
    match &rewrite.stage {
        Stage::Writing => line(None, "Writing it another way\u{2026}".into()),
        Stage::Written => line(
            Some((Icon::Alert, palette.warning)),
            "Not compared: every environment of this database is protected, so there is nowhere \
             to run both."
                .into(),
        ),
        Stage::Comparing(on) => line(
            None,
            format!("Running both on {on}, with the same values\u{2026}").into(),
        ),
        // A cheap shared string.
        Stage::Failed(why) => line(Some((Icon::Alert, palette.warning)), why.clone()),
        Stage::Compared(on, rows) => {
            let same = rows.iter().filter(|row| row.same == Same::Yes).count();
            let faster = rows.iter().filter(|row| row.now_ms < row.before_ms).count();
            let of = |n: usize| format!("{n} of {}", rows.len());
            let said = if same == rows.len() && same == 1 {
                format!("The same rows on {on}")
            } else if same == rows.len() {
                format!(
                    "The same rows on {on}, for each of {} sets of values",
                    rows.len()
                )
            } else {
                format!("Not the same rows on {on} every time")
            };
            card(palette)
                .child(check_row(0, same == rows.len(), said, of(same), palette))
                .child(check_row(
                    1,
                    faster * 2 > rows.len(),
                    "Faster".to_owned(),
                    of(faster),
                    palette,
                ))
        }
    }
}

const FIGURE: f32 = 104.;

/// Each set of values with the rows and times of both.
fn comparison(on: &str, rows: &[Comparison], palette: &Palette) -> Div {
    let cell = |text: String| {
        div()
            .w(px(FIGURE))
            .flex_none()
            .text_right()
            .tabular()
            .child(text)
    };
    let row = |values: AnyElement, cells: [String; 3], same: AnyElement| {
        div()
            .px(px(S4))
            .py(px(S2))
            .flex()
            .items_center()
            .gap(px(S3))
            .border_t_1()
            .border_color(rgb(palette.line))
            .child(div().flex_1().min_w_0().truncate().child(values))
            .children(cells.map(cell))
            .child(div().w(px(FIGURE)).flex_none().child(same))
    };
    let head = row(
        "Values".into_any_element(),
        ["Rows".to_owned(), "Before".to_owned(), "Now".to_owned()],
        "Same rows".into_any_element(),
    )
    .small()
    .text_color(rgb(palette.muted));
    let body = rows.iter().map(|compared| {
        let (same, ink) = match compared.same {
            Same::Yes => ("Yes".to_owned(), palette.ok),
            Same::No { rows } if rows == compared.rows => ("Others".to_owned(), palette.danger),
            Same::No { rows } => (units::count(rows, "row", "rows"), palette.danger),
        };
        let values = if compared.values.is_empty() {
            "as it is".to_owned()
        } else {
            compared.values.to_string()
        };
        row(
            div().mono().truncate().child(values).into_any_element(),
            [
                units::grouped(compared.rows),
                time_said(compared.before_ms),
                time_said(compared.now_ms),
            ],
            div().text_color(rgb(ink)).child(same).into_any_element(),
        )
    });
    div()
        .child(card_head(
            "Compared with the version it replaces",
            "Read-only, with values the table holds",
            palette,
        ))
        .child(head)
        .children(body)
        .child(
            div()
                .px(px(S4))
                .py(px(S2))
                .border_t_1()
                .border_color(rgb(palette.line))
                .small()
                .text_color(rgb(palette.muted))
                .child(format!("Both ran on {on}.")),
        )
}
