//! The section's pages of lists: what is to do, with where the server's
//! time goes, what was set aside, and what to set up when the server
//! doesn't count its queries.

use gpui::{
    AnyElement, ClipboardItem, Context, Div, IntoElement, ParentElement, SharedString, Styled, div,
    prelude::*, px, relative, rgb, rgba,
};
use sequelizer_engine::optimise::{Finding, What, span_said, time_said};

use super::finding::sql_block;
use super::{Counts, ForQuery, Found, Got, Optimise, OptimiseEvent, Page};
use crate::assets::Icon;
use crate::db::{Counting, counting};
use crate::motion::Refresh;
use crate::shell::flat::{card, nothing};
use crate::theme::Palette;
use crate::theme::size::{HAIR, ICON, PAGE, RADIUS_SMALL, S1, S2, S3, S4, S6, TIGHT};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, icon, tip};
use crate::{sql_text, units};

/// The queries named on the bar, and the least of it one is named for.
const NAMED: usize = 4;
const LEAST: f64 = 0.04;
const BAR: f32 = 32.;

/// A page: its name and a line under it, buttons at the right, and what
/// it holds, scrolled.
pub(in crate::shell) fn page(
    id: &'static str,
    title: impl Into<SharedString>,
    said: impl Into<SharedString>,
    buttons: Vec<AnyElement>,
    body: Vec<AnyElement>,
    palette: &Palette,
) -> Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(
            div()
                .flex_none()
                .px(px(PAGE))
                .pt(px(S4))
                .pb(px(S3))
                .flex()
                .items_center()
                .gap(px(S2))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().heading().truncate().child(title.into()))
                        .child(
                            div()
                                .truncate()
                                .text_color(rgb(palette.muted))
                                .child(said.into()),
                        ),
                )
                .children(buttons),
        )
        .child(
            div()
                .id(id)
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(PAGE))
                .pb(px(S6))
                .flex()
                .flex_col()
                .gap(px(S3))
                .children(body),
        )
}

/// A card's heading, with a quiet word at its right.
pub(super) fn card_head(title: &'static str, beside: &'static str, palette: &Palette) -> Div {
    div()
        .px(px(S4))
        .py(px(S3))
        .flex()
        .items_center()
        .child(div().flex_1().semibold().child(title))
        .child(div().small().text_color(rgb(palette.muted)).child(beside))
}

/// How far a row's word is to be believed, on a quiet ground; `proven`
/// for what was run and held.
pub(super) fn label(said: &'static str, proven: bool, palette: &Palette) -> Div {
    let (ground, ink) = if proven {
        (palette.chip, palette.chip_text)
    } else {
        (palette.ground, palette.work_text)
    };
    div()
        .flex_none()
        .px(px(TIGHT))
        .py(px(1.))
        .rounded(px(RADIUS_SMALL))
        .bg(rgb(ground))
        .small()
        .text_color(rgb(ink))
        .child(said)
}

/// The mark a finding's kind has.
const fn mark(finding: &Finding) -> Icon {
    match finding.what {
        What::Index(_) => Icon::Stack,
        What::Hidden { .. } => Icon::Code,
        What::Drop { .. } => Icon::Close,
        What::Vacuum { .. } => Icon::Table,
    }
}

/// Empties the server's list of statements, so that it counts all again.
const COUNT_AFRESH: &str = "TRUNCATE TABLE performance_schema.events_statements_summary_by_digest;";

/// What to say where the server's list of statements is full.
fn uncounted(missed: u64) -> Option<String> {
    (missed > 0).then(|| {
        format!(
            "The server\u{2019}s list of statements is full, so new ones aren\u{2019}t here: {} not \
             counted, of any database on it. An administrator can empty it, to count afresh:",
            crate::connect::plural(missed, "run")
        )
    })
}

/// The same, with what empties it.
fn uncounted_note(missed: u64, palette: &Palette) -> Option<AnyElement> {
    let sql = div().mono().text_color(rgb(palette.muted));
    let note = div().small().flex().flex_col().gap(px(TIGHT));
    let said = uncounted(missed)?;
    Some(
        note.child(said)
            .child(sql.child(COUNT_AFRESH))
            .into_any_element(),
    )
}

impl Optimise {
    pub(super) fn to_do_page(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let found = match &self.got {
            Got::Found(found) => found,
            Got::Failed(why) => return self.not_read(why, palette, cx),
            Got::Nothing => {
                let said = if self.place.is_none() {
                    "What is slow shows here once the database connects.".to_owned()
                } else {
                    format!("Reading {}\u{2019}s own statistics\u{2026}", self.here())
                };
                return page(
                    "optimise",
                    "Optimise",
                    said,
                    Vec::new(),
                    Vec::new(),
                    palette,
                )
                .into_any_element();
            }
        };
        if found.counts != Counts::Yes && !self.without {
            return self.set_up(found.counts, palette, cx);
        }
        let said = match (found.counts, &self.reading) {
            (_, Some(_)) => "Reading again\u{2026}".to_owned(),
            (Counts::Yes, None) => format!(
                "From {}\u{2019}s own statistics, the last {}.",
                self.here(),
                span_said(found.facts.span).trim_start_matches("1 ")
            ),
            (_, None) => "Without query statistics: only its indexes and tables.".to_owned(),
        };
        let buttons = vec![
            Button::new("optimise-check-one", "Check a query")
                .icon(Icon::Code)
                .render(palette)
                .on_click(cx.listener(|view, _, _, cx| view.show(Page::Check, cx)))
                .into_any_element(),
            Refresh::new("optimise-refresh", "Read the statistics again")
                .busy(self.reading.is_some())
                .on_click(cx.listener(|view, _, _, cx| view.read(cx)))
                .into_any_element(),
        ];
        let rows: Vec<AnyElement> = self
            .to_do()
            .enumerate()
            .map(|(at, finding)| self.finding_row(at, finding, found, palette, cx))
            .collect();
        let mut body = Vec::with_capacity(3);
        if found.counts == Counts::Yes && found.facts.busy_ms > 0. {
            body.push(self.where_it_goes(found, palette).into_any_element());
        }
        if rows.is_empty() {
            let (title, said) = if self.aside.is_empty() {
                (
                    "Nothing worth changing",
                    "Its queries go straight to the rows they need, and its indexes are read.",
                )
            } else {
                (
                    "Nothing else worth changing",
                    "Only what you set aside, which comes back if the numbers change a lot.",
                )
            };
            body.push(nothing(title.to_owned(), said, palette));
        } else {
            body.push(
                card(palette)
                    .child(card_head(
                        "Worth doing",
                        "Most time given back first",
                        palette,
                    ))
                    .children(rows)
                    .into_any_element(),
            );
        }
        body.extend(uncounted_note(found.missed, palette));
        let foot = if self.ai_on(cx) {
            "Nothing here changes the database by itself."
        } else {
            "AI is off on this connection: these come from its statistics and plans alone. \
             Nothing here changes the database by itself."
        };
        body.push(
            div()
                .small()
                .text_color(rgb(palette.muted))
                .child(foot)
                .into_any_element(),
        );
        page("optimise", "Optimise", said, buttons, body, palette).into_any_element()
    }

    /// The hours the server's queries take, and which take them.
    fn where_it_goes(&self, found: &Found, palette: &Palette) -> Div {
        let facts = &found.facts;
        let saving: Vec<f64> = self
            .to_do()
            .map(|finding| finding.saves_ms)
            .filter(|saves| *saves > 0.)
            .collect();
        let back = saving.iter().sum::<f64>().min(facts.busy_a_day());
        let title = match saving.len() {
            0 if self.aside.is_empty() => "Its queries are as fast as they get".to_owned(),
            0 => "Nothing else would make it faster".to_owned(),
            1 => format!("1 change would give back {} a day", time_said(back)),
            n => format!("{n} changes would give back {} a day", time_said(back)),
        };
        let shares: Vec<(String, f64)> = facts
            .queries
            .iter()
            // A COMMIT, or an EXPLAIN of ours, says nothing by its name.
            .filter(|query| !query.scans.is_empty())
            .map(|query| (query.about(), query.total_ms / facts.busy_ms))
            .take_while(|(_, share)| *share >= LEAST)
            .take(NAMED)
            .collect();
        let rest = (1. - shares.iter().map(|(_, share)| share).sum::<f64>()).max(0.);
        let shade = |at: usize| match at {
            0 => 0xff,
            1 => 0xc0,
            2 => 0x85,
            _ => 0x58,
        };
        let part = |at: usize, name: String, share: f64, ground, ink| {
            let said = format!("{name}: {:.0}% of the time", share * 100.);
            div()
                .id(("busy", at))
                .h_full()
                .w(relative(units::fraction_of(share, 1.)))
                .min_w(px(2.))
                .px(px(S2))
                .flex()
                .items_center()
                .overflow_hidden()
                .bg(rgba(ground))
                .text_color(rgb(ink))
                // Too narrow for a word, it is named on resting there.
                .when(share >= 0.08, |d| d.child(div().truncate().child(name)))
                .tooltip(tip(said, None))
        };
        let first = shares.into_iter().enumerate().map(|(at, (name, share))| {
            let ink = if at == 0 {
                palette.on_accent
            } else {
                palette.work_text
            };
            part(at, name, share, palette.accent << 8 | shade(at), ink)
        });
        card(palette)
            .p(px(S4))
            .child(div().title().child(title))
            .child(div().text_color(rgb(palette.muted)).child(format!(
                "Queries keep this server busy for {} a day. This is where it goes.",
                time_said(facts.busy_a_day())
            )))
            .child(
                div()
                    .mt(px(S3))
                    .h(px(BAR))
                    .w_full()
                    .flex()
                    .gap(px(HAIR))
                    .rounded(px(RADIUS_SMALL))
                    .overflow_hidden()
                    .small()
                    .medium()
                    .children(first)
                    .child(
                        part(
                            NAMED,
                            "everything else".to_owned(),
                            rest,
                            palette.ground << 8 | 0xff,
                            palette.muted,
                        )
                        .flex_1(),
                    ),
            )
    }

    fn finding_row(
        &self,
        at: usize,
        finding: &Finding,
        found: &Found,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let key = finding.key();
        let compared = self.rewritten_the_same(&key);
        let (word, proven) = match &finding.what {
            _ if self
                .outcome(&key)
                .is_some_and(super::trial::Outcome::helped) =>
            {
                ("Tried", true)
            }
            What::Hidden { .. } if compared => ("Rewritten, rows compared", true),
            What::Index(_) | What::Hidden { .. } => ("Estimated", false),
            What::Drop { .. } | What::Vacuum { .. } => ("From its statistics", false),
        };
        let often = finding.helps().map_or_else(String::new, |helped| {
            let times = units::grouped(crate::shell::plan::whole(helped.calls_a_day));
            format!(" {times} times a day")
        });
        let (gives, costs) = match &finding.what {
            What::Index(index) => (
                format!("{} a day", time_said(finding.saves_ms)),
                format!("{} more", units::bytes(index.bytes)),
            ),
            What::Hidden { .. } => (
                format!("{} a day", time_said(finding.saves_ms)),
                "Nothing to store".to_owned(),
            ),
            What::Drop { .. } => (
                format!("{} back", units::bytes(finding.gives_back())),
                "Quicker changes".to_owned(),
            ),
            What::Vacuum { .. } => (
                "Smaller, steadier reads".to_owned(),
                found
                    .facts
                    .table(&finding.schema, &finding.table)
                    .map_or_else(String::new, |t| {
                        format!("{} dead rows", units::grouped(t.dead))
                    }),
            ),
        };
        let line = |text: String| {
            div()
                .small()
                .truncate()
                .text_color(rgb(palette.muted))
                .child(text)
        };
        div()
            .id(("finding", at))
            .debug_selector(move || format!("finding-{at}"))
            .px(px(S4))
            .py(px(S3))
            .flex()
            .items_center()
            .gap(px(S3))
            .border_t_1()
            .border_color(rgb(palette.line))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(palette.stripe)))
            .child(icon(mark(finding), ICON, palette.muted))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(S2))
                            .child(div().medium().truncate().child(finding.title()))
                            .child(label(word, proven, palette)),
                    )
                    .child(line(
                        format!("{}.{often}", finding.why()).replace("..", "."),
                    )),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .items_end()
                    .tabular()
                    .child(div().medium().child(gives))
                    .child(line(costs)),
            )
            .on_click(cx.listener(move |view, _, _, cx| {
                view.show(Page::Finding(key.clone()), cx); // may be pressed again
            }))
            .into_any_element()
    }

    fn not_read(&self, why: &SharedString, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let again = Button::new("optimise-again", "Try again")
            .disabled(self.reading.is_some())
            .render(palette)
            .on_click(cx.listener(|view, _, _, cx| view.read(cx)))
            .into_any_element();
        let why = div()
            .max_w(px(640.))
            .text_color(rgb(palette.danger))
            .child(why.clone()) // a cheap shared string
            .into_any_element();
        let said = "Its statistics couldn\u{2019}t be read.";
        page(
            "optimise",
            "Optimise",
            said,
            vec![again],
            vec![why],
            palette,
        )
        .into_any_element()
    }

    /// The server doesn't count its queries: how to have it do so.
    fn set_up(&self, counts: Counts, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let dialect = self.dialect();
        let login = self.place.as_ref().map(|place| place.connection.user());
        let Counting {
            why,
            sql,
            note,
            without,
        } = counting(
            dialect,
            counts == Counts::NotCreated,
            login.unwrap_or_default(),
        );
        let lines = sql_text::lines(&sql, dialect, 8, palette);
        // Each button's own.
        let sql = SharedString::from(sql);
        let copied = sql.clone();
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(600.))
                    .flex()
                    .flex_col()
                    .gap(px(S4))
                    .child(
                        div()
                            .heading()
                            .child("This server doesn\u{2019}t keep query statistics"),
                    )
                    .child(div().text_color(rgb(palette.muted)).child(why))
                    .child(card(palette).p(px(S4)).children(lines))
                    .child(
                        div()
                            .flex()
                            .gap(px(S2))
                            .child(
                                Button::new("optimise-setup-open", "Open in Query")
                                    .kind(Kind::Primary)
                                    .icon(Icon::Code)
                                    .render(palette)
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.emit(OptimiseEvent::Open(Box::new(ForQuery {
                                            sql: sql.to_string(),
                                            title: "Query statistics".into(),
                                            note: note.into(),
                                            table: None,
                                            makes: None,
                                            rewrites: None,
                                        })));
                                    })),
                            )
                            .child(
                                Button::new(
                                    "optimise-setup-copy",
                                    "Copy for whoever runs the server",
                                )
                                .icon(Icon::Copy)
                                .render(palette)
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copied.to_string(),
                                    ));
                                }),
                            ),
                    )
                    .child(
                        div()
                            .pt(px(S3))
                            .border_t_1()
                            .border_color(rgb(palette.border))
                            .flex()
                            .gap(px(S1))
                            .text_color(rgb(palette.muted))
                            .child(without)
                            .child(
                                div()
                                    .id("optimise-without")
                                    .debug_selector(|| "optimise-without".to_owned())
                                    .cursor_pointer()
                                    .underline()
                                    .text_color(rgb(palette.accent))
                                    .child("Show those")
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.without = true;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn aside_page(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let rows = self.aside.iter().enumerate().map(|(at, aside)| {
            let key = aside.key.clone(); // the press's own
            let said = if aside.said.is_empty() {
                "You gave no reason".to_owned()
            } else {
                format!("You said: {}", aside.said)
            };
            let saves = (aside.saves_ms > 0.).then(|| {
                div()
                    .small()
                    .tabular()
                    .text_color(rgb(palette.muted))
                    .child(format!("{} a day", time_said(aside.saves_ms)))
            });
            div()
                .px(px(S4))
                .py(px(S3))
                .flex()
                .items_center()
                .gap(px(S3))
                .when(at > 0, |d| d.border_t_1().border_color(rgb(palette.line)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().medium().truncate().child(aside.title.to_string()))
                        .child(
                            div()
                                .small()
                                .truncate()
                                .text_color(rgb(palette.muted))
                                .child(said),
                        ),
                )
                .children(saves)
                .child(
                    Button::new(("bring-back", at), "Bring it back")
                        .icon(Icon::Back)
                        .render(palette)
                        .debug_selector(move || format!("bring-back-{at}"))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            let key = key.clone(); // the job's own
                            view.decide(move |store, server| store.bring_back(server, &key), cx);
                        })),
                )
        });
        let body = if self.aside.is_empty() {
            nothing(
                "Nothing set aside".to_owned(),
                "What isn\u{2019}t worth doing can be set aside from its page, with why.",
                palette,
            )
        } else {
            card(palette).children(rows).into_any_element()
        };
        let said = "These stay here until the numbers change a lot.";
        page(
            "optimise-set-aside",
            "Set aside",
            said,
            Vec::new(),
            vec![body],
            palette,
        )
        .into_any_element()
    }

    /// A conversation's slow answer, while it is looked into and where
    /// nothing, or more than one thing, would make it faster.
    pub(super) fn answer_page(&self, palette: &Palette) -> AnyElement {
        let Some(answer) = &self.answer else {
            return self.check_page(palette);
        };
        // An entity handle is a cheap reference.
        let check = self.answer_check.clone().into_any_element();
        let sql = card(palette).child(sql_block(self.dialect(), &answer.slow.sql, palette));
        page(
            "optimise-answer",
            // A cheap shared string.
            answer.slow.name.clone(),
            answer.said(),
            Vec::new(),
            vec![check, sql.into_any_element()],
            palette,
        )
        .into_any_element()
    }

    pub(super) fn check_page(&self, palette: &Palette) -> AnyElement {
        // An entity handle is a cheap reference.
        let check = self.check.clone().into_any_element();
        let said = "Paste one and see whether it could be faster. It isn\u{2019}t run.";
        page(
            "optimise-check-page",
            "Check a query",
            said,
            Vec::new(),
            vec![check],
            palette,
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::uncounted;

    #[test]
    fn a_full_list_of_statements_is_said_and_one_with_room_isnt() {
        assert_eq!(uncounted(0), None);
        assert!(uncounted(8_119).unwrap().contains("8,119 runs not counted"));
    }
}
