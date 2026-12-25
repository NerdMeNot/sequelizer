//! What Meaning draws on the database's own page: the setup, a run under
//! way, and what is known once described.

use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    AnyElement, Context, Div, Entity, Focusable as _, IntoElement, ParentElement, Render,
    SharedString, Stateful, Styled, Window, div, prelude::*, px, rgb,
};
use sequelizer_context::atlas::{Ledger, Source};
use sequelizer_context::meaning::{ColumnLine, Standing, term_key};
use sequelizer_context::{Name, facts::Line};

use super::data::{Described, HOLDS, Known};
use super::run::{Run, Step};
use super::{Meaning, MeaningEvent, Setup, Stage};
use crate::assets::Icon;
use crate::shell::assistant::setup;
use crate::theme::size::{
    CARD_ROW, ICON, ICON_SMALL, RADIUS_LARGE, RADIUS_SMALL, S1, S2, S3, S4, S6,
};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, icon};
use crate::units;

/// The setup's column, centred on the page.
const SETUP: f32 = 600.;
/// The first column of a card's rows: a column's name, a word.
pub(super) const NAME: f32 = 150.;
/// The mark at a row's end.
pub(in crate::shell) const MARK: f32 = 104.;

impl Meaning {
    fn tick(&mut self, schema: &str, cx: &mut Context<Self>) {
        if let Some(setup) = &mut self.setup {
            if !setup.turned.remove(schema) {
                setup.turned.insert(schema.into());
            }
            cx.notify();
        }
    }

    // ---- The setup ----

    fn setup_page(&self, setup: &Setup, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let known = self.known.as_ref().filter(|k| k.catalog.is_some());
        let body = match known {
            None => vec![
                div()
                    .text_color(rgb(palette.muted))
                    .child("Reading its tables…")
                    .into_any_element(),
            ],
            Some(known) => vec![
                self.schemas_card(known, setup, palette, cx),
                self.reads(known, palette, cx),
                self.go(known, setup, palette, cx),
            ],
        };
        div()
            .id("meaning-setup")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .p(px(S6))
            .child(
                div()
                    .my_auto()
                    .w_full()
                    .max_w(px(SETUP))
                    .flex()
                    .flex_col()
                    .gap(px(S4))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(S1))
                            .child(
                                div()
                                    .headline()
                                    .child(format!("Let AI describe {}", self.place.database)),
                            )
                            .child(div().prose().text_color(rgb(palette.muted)).child(
                                "It reads the database the way a new colleague would, and writes \
                                 down what each table, column and code is. Answers use it \
                                 straight away.",
                            )),
                    )
                    .children(body),
            )
            .into_any_element()
    }

    fn schemas_card(
        &self,
        known: &Known,
        setup: &Setup,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let all: usize = known.schemas.iter().map(|s| s.tables.len()).sum();
        let chosen = self.chosen().len();
        card(palette)
            .child(
                div()
                    .h(px(CARD_ROW + S1))
                    .px(px(S4))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .body()
                            .semibold()
                            .child(format!("Everything in {}", self.place.database)),
                    )
                    .child(muted(format!("{chosen} of {all} tables"), palette)),
            )
            .children(known.schemas.iter().enumerate().map(|(at, schema)| {
                let on = setup.ticks(schema);
                let tables = units::count(
                    u64::try_from(schema.tables.len()).unwrap_or(u64::MAX),
                    "table",
                    "tables",
                );
                let said = match schema.aside.filter(|_| !on) {
                    Some(why) => format!("{tables}. {why}"),
                    None => tables,
                };
                // The event's own copy of the name.
                let name = schema.name.clone();
                div()
                    .id(("meaning-schema", at))
                    .debug_selector(move || format!("meaning-schema-{at}"))
                    .h(px(CARD_ROW))
                    .px(px(S4))
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .border_t_1()
                    .border_color(rgb(palette.line))
                    .cursor_pointer()
                    .hover(|row| row.bg(rgb(palette.hover)))
                    .child(tick(on, palette))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(SharedString::from(schema.name.to_string())),
                    )
                    .child(muted(said, palette))
                    .on_click(cx.listener(move |view, _, _, cx| view.tick(&name, cx)))
            }))
            .into_any_element()
    }

    /// A few values too, or names and queries only.
    fn reads(&self, known: &Known, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let values = self.sends_values();
        let option = |id: &'static str, on: bool, title: &'static str, said: SharedString| {
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .flex_1()
                .min_w_0()
                .px(px(S3))
                .py(px(S2 + 2.))
                .flex()
                .flex_col()
                .gap(px(2.))
                .rounded(px(RADIUS_LARGE))
                .border_1()
                .border_color(rgb(if on { palette.accent } else { palette.border }))
                .bg(rgb(if on { palette.dock } else { palette.work }))
                .child(div().body().medium().child(title))
                .child(div().small().text_color(rgb(palette.muted)).child(said))
        };
        let few = match known.values {
            Ok(()) => option(
                "meaning-values",
                values,
                "A few values too",
                "So codes make sense. Personal columns are left out".into(),
            )
            .cursor_pointer()
            .on_click(cx.listener(|view, _, _, cx| view.send_values(true, cx))),
            Err(why) => {
                option("meaning-values", false, "A few values too", why.into()).opacity(0.6)
            }
        };
        div()
            .flex()
            .gap(px(S3))
            .child(few)
            .child(
                option(
                    "meaning-names",
                    !values,
                    "Names and queries only",
                    "Nothing from your rows".into(),
                )
                .cursor_pointer()
                .on_click(cx.listener(|view, _, _, cx| view.send_values(false, cx))),
            )
            .into_any_element()
    }

    /// Typing goes to the key asked for.
    pub(super) fn focus_who(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(who) = &self.who {
            let field = who.view.read(cx).field().read(cx).focus_handle(cx);
            window.focus(&field, cx);
        }
    }

    fn send_values(&mut self, values: bool, cx: &mut Context<Self>) {
        if let Some(setup) = &mut self.setup {
            setup.values = Some(values);
            cx.notify();
        }
    }

    fn go(
        &self,
        known: &Known,
        setup: &Setup,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        if let Some(who) = self.asks_who(None) {
            // Entity handles are cheap references.
            let not_now =
                not_now(palette).on_click(cx.listener(|view, _, _, cx| view.cancel_who(cx)));
            return who_card(who.clone(), not_now, palette).into_any_element();
        }
        let chosen = self.chosen().len();
        let values = self.sends_values();
        let tokens: u64 = known
            .schemas
            .iter()
            .filter(|schema| setup.ticks(schema))
            .map(|schema| schema.tokens + if values { schema.values } else { 0 })
            .sum();
        let about = if known.model.is_some() {
            format!(
                "About {} tokens. Changes nothing in the database.",
                units::grouped(tokens.div_ceil(1_000) * 1_000)
            )
        } else {
            match known.keyless {
                Some(vendor) => format!(
                    "Your {} key is needed first.",
                    sequelizer_ai::display_name(vendor)
                ),
                None => "Nobody answers yet.".to_owned(),
            }
        };
        let press = if known.model.is_some() {
            let tables = units::count(u64::try_from(chosen).unwrap_or(u64::MAX), "table", "tables");
            Button::new("meaning-start", format!("Describe {tables}"))
                .kind(Kind::Primary)
                .icon(Icon::Sparkle)
                .disabled(chosen == 0)
                .render(palette)
                .debug_selector(|| "meaning-start".to_owned())
                .on_click(cx.listener(|view, _, _, cx| view.start(cx)))
        } else {
            let words = if known.keyless.is_some() {
                "Paste the key"
            } else {
                "Choose who answers"
            };
            Button::new("meaning-model", words)
                .kind(Kind::Primary)
                .render(palette)
                .debug_selector(|| "meaning-model".to_owned())
                .on_click(cx.listener(|view, _, window, cx| {
                    view.ask_who(view.need(), None, cx);
                    view.focus_who(window, cx);
                }))
        };
        div()
            .flex()
            .items_center()
            .gap(px(S3))
            .child(press)
            .child(muted(about, palette).flex_1().min_w_0().truncate())
            .child(
                Button::new("meaning-cancel", "Not now")
                    .kind(Kind::Quiet)
                    .render(palette)
                    .debug_selector(|| "meaning-cancel".to_owned())
                    .on_click(cx.listener(|view, _, _, cx| view.cancel_setup(cx))),
            )
            .into_any_element()
    }

    // ---- A run ----

    fn running_page(&self, run: &Run, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        div()
            .id("meaning-running")
            .size_full()
            .overflow_y_scroll()
            .px(px(20.))
            .py(px(S4))
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .headline()
                                    .truncate()
                                    .child(self.place.database.to_string()),
                            )
                            .child(
                                div().body().text_color(rgb(palette.muted)).child(
                                    "Being described. Go on working, it carries on by itself.",
                                ),
                            ),
                    )
                    .child(
                        Button::new("meaning-stop", "Stop, keep what's done")
                            .render(palette)
                            .debug_selector(|| "meaning-stop".to_owned())
                            .on_click(cx.listener(|view, _, _, cx| view.end(cx))),
                    ),
            )
            .child(progress(run, palette))
            .children(
                run.last
                    .as_ref()
                    .map(|(name, lines)| written(name, lines, palette)),
            )
            .into_any_element()
    }

    // ---- Described ----

    fn described_page(
        &self,
        known: &Known,
        described: Described,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let about: Vec<&str> = known.database.about.iter().map(Line::as_str).collect();
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .when(!about.is_empty(), |d| {
                d.child(div().lead().child(about.join(" ")))
            })
            .child(self.told(muted(described_words(described), palette), palette, cx))
            .children(
                self.missed
                    .clone()
                    .map(|missed| div().body().text_color(rgb(palette.warning)).child(missed)),
            )
            .when(!known.asks.is_empty(), |d| {
                d.child(questions(known, palette, cx))
            })
            .child(words(known, palette, cx))
            .when(!known.database.rules.is_empty(), |d| {
                d.child(rules(known, palette))
            })
            .child(schemas(known, palette, cx))
            .into_any_element()
    }
}

impl Meaning {
    /// A line on how it was described, with History at its end.
    fn told(&self, words: Div, palette: &Palette, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(S1))
            .child(words.flex_1().min_w_0())
            .when(self.has_others(), |d| {
                let words = match self.not_used() {
                    0 => format!("How {} differs", self.environment()),
                    n => format!("{n} different on {}", self.environment()),
                };
                d.child(
                    Button::new("meaning-differs", words)
                        .icon(Icon::Scales)
                        .kind(Kind::Quiet)
                        .render(palette)
                        .debug_selector(|| "meaning-differs".to_owned())
                        .on_click(cx.listener(|view, _, _, cx| view.open_fitting(cx))),
                )
            })
            .when(self.known.as_ref().is_some_and(|k| k.past), |d| {
                d.child(
                    Button::new("meaning-history", "History")
                        .icon(Icon::History)
                        .kind(Kind::Quiet)
                        .render(palette)
                        .debug_selector(|| "meaning-history".to_owned())
                        .on_click(cx.listener(|view, _, _, cx| view.open_past(cx))),
                )
            })
    }
}

impl Render for Meaning {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let page = match (self.stage(), &self.run, &self.setup, &self.known) {
            (Stage::Running, Some(run), ..) => Some(self.running_page(run, palette, cx)),
            (Stage::Setup, _, Some(setup), _) => Some(self.setup_page(setup, palette, cx)),
            (Stage::History, ..) => self
                .past
                .as_ref()
                .map(|past| self.past_page(past, palette, cx)),
            (Stage::Fitting, ..) => self
                .fitting
                .as_ref()
                .map(|fitting| self.fitting_page(fitting, palette, cx)),
            (Stage::Asked, ..) => self
                .asked
                .as_ref()
                .map(|asked| self.asked_page(asked, palette, cx)),
            (Stage::Described, _, _, Some(known)) => known
                .described()
                .map(|described| self.described_page(known, described, palette, cx)),
            // Nothing kept: why, if a run couldn't write anything; and
            // what there was, if it was all undone.
            _ => {
                (self.missed.is_some() || self.known.as_ref().is_some_and(|k| k.past)).then(|| {
                    let words = match &self.missed {
                        Some(missed) => div()
                            .body()
                            .text_color(rgb(palette.danger))
                            .child(missed.clone()),
                        None => muted("Nothing is described now.".to_owned(), palette),
                    };
                    self.told(words, palette, cx).into_any_element()
                })
            }
        };
        let whole = self.stage().is_whole();
        div()
            .when(whole, |d| d.size_full().bg(rgb(palette.page)))
            .children(self.failed.clone().map(|failed| {
                div()
                    .body()
                    .p(px(S2))
                    .text_color(rgb(palette.danger))
                    .child(failed)
            }))
            .children(page)
    }
}

/// "Described by AI just now: 19 tables, 188 of 191 columns."
fn described_words(described: Described) -> String {
    let secs = |t: SystemTime| t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let by = described.by_ai.map_or_else(
        || "Described".to_owned(),
        |at| {
            format!(
                "Described by AI {}",
                units::ago(secs(SystemTime::now()), secs(at))
            )
        },
    );
    let of = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
    format!(
        "{by}: {}, {} of {} columns.",
        units::count(of(described.tables), "table", "tables"),
        units::grouped(of(described.columns)),
        units::grouped(of(described.of)),
    )
}

/// How far the run is, and its steps.
fn progress(run: &Run, palette: &Palette) -> Div {
    let of = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
    let whole = run.step == Step::Whole;
    let tables = match run.step {
        Step::Queries => Mark::Waiting,
        Step::Tables => Mark::Now,
        Step::Whole => Mark::Done,
    };
    let writing: Vec<String> = run.writing.iter().map(ToString::to_string).collect();
    let queries = match run.statements {
        Some(0) => "None yet".to_owned(),
        Some(n) => units::count(of(n), "query", "queries"),
        None => String::new(),
    };
    let withheld = match run.withheld {
        0 => String::new(),
        n => format!(
            "{} skipped",
            units::count(of(n), "personal column", "personal columns")
        ),
    };
    let steps = [
        Some((
            Mark::Done,
            "Read names, keys and comments".to_owned(),
            units::count(of(run.catalog.len()), "table", "tables"),
        )),
        Some((
            if run.statements.is_some() {
                Mark::Done
            } else {
                Mark::Now
            },
            "Read the queries you ran here".to_owned(),
            queries,
        )),
        run.values
            .then(|| (tables, "Look at a few values".to_owned(), withheld)),
        Some((
            tables,
            if writing.is_empty() {
                "Write what each table is".to_owned()
            } else {
                format!("Writing {}", writing.join(", "))
            },
            String::new(),
        )),
        run.values.then(|| {
            (
                tables,
                "Check each line against the data".to_owned(),
                match run.held {
                    0 => String::new(),
                    n => format!("{} true of the data", units::count(of(n), "line", "lines")),
                },
            )
        }),
        Some((
            if whole { Mark::Now } else { Mark::Waiting },
            "Work out what only you would know".to_owned(),
            String::new(),
        )),
    ];
    far(run, palette).children(
        steps
            .into_iter()
            .flatten()
            .map(|(mark, said, aside)| step(mark, said, aside, palette)),
    )
}

/// The steps' card, with how many tables are in.
fn far(run: &Run, palette: &Palette) -> Div {
    let of = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
    card(palette).child(
        div()
            .p(px(S4))
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(div().body().semibold().tabular().child(format!(
                        "{} of {}",
                        run.done,
                        units::count(of(run.tables.len()), "table", "tables")
                    )))
                    .child(
                        muted(
                            format!("{} tokens so far", units::grouped(run.tokens)),
                            palette,
                        )
                        .tabular(),
                    ),
            )
            .child(
                div().h(px(S2)).rounded(px(S1)).bg(rgb(palette.line)).child(
                    div()
                        .h_full()
                        .rounded(px(S1))
                        .bg(rgb(palette.accent))
                        .w(gpui::relative(run.share())),
                ),
            ),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    Done,
    Now,
    Waiting,
}

fn step(mark: Mark, said: String, aside: String, palette: &Palette) -> Div {
    let ring = div()
        .size(px(18.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full();
    let ring = match mark {
        Mark::Done => ring
            .bg(rgb(palette.ok))
            .child(icon(Icon::Check, ICON_SMALL, palette.work)),
        Mark::Now => ring.border_2().border_color(rgb(palette.accent)),
        Mark::Waiting => ring.border_2().border_color(rgb(palette.border)),
    };
    div()
        .min_h(px(CARD_ROW + S1))
        .px(px(S4))
        .flex()
        .items_center()
        .gap(px(S3))
        .border_t_1()
        .border_color(rgb(palette.line))
        .child(ring)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .when(mark == Mark::Now, theme::ty::Type::medium)
                .when(mark == Mark::Waiting, |d| d.text_color(rgb(palette.muted)))
                .child(said),
        )
        .child(muted(aside, palette).flex_none().tabular())
}

/// The table just written, a line a column.
fn written(name: &Name, lines: &[ColumnLine], palette: &Palette) -> Div {
    card(palette)
        .child(
            div()
                .h(px(CARD_ROW + S1))
                .px(px(S4))
                .flex()
                .items_center()
                .gap(px(S2))
                .child(icon(Icon::Table, ICON, palette.muted))
                .child(div().mono().child(name.to_string()))
                .child(muted("just now".to_owned(), palette)),
        )
        .children(
            lines
                .iter()
                .map(|line| column(line, None, palette).child(standing(line.standing, palette))),
        )
}

/// One column: its name and type, what it holds with its codes; how
/// sure that is ([`standing`]) goes at the end. A guess is tinted.
pub(super) fn column(line: &ColumnLine, note: Option<&str>, palette: &Palette) -> Div {
    let guess = line.standing == Standing::Guess;
    div()
        .px(px(S4))
        .py(px(S2))
        .flex()
        .items_center()
        .gap(px(S3))
        .border_t_1()
        .border_color(rgb(palette.line))
        .when(guess, |d| d.bg(rgb(palette.dock)))
        .child(
            div()
                .w(px(NAME))
                .flex_none()
                .overflow_hidden()
                .child(div().mono().truncate().child(line.column.to_string()))
                .child(
                    div()
                        .caption()
                        .truncate()
                        .text_color(rgb(palette.muted))
                        .child(line.type_name.to_string()),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(S1))
                .children(
                    line.means
                        .as_ref()
                        .map(|means| div().body().child(means.to_string())),
                )
                .when(line.standing == Standing::Nothing, |d| {
                    d.child(
                        div()
                            .body()
                            .text_color(rgb(palette.muted))
                            .child("Write what it means"),
                    )
                })
                .children(note.map(|note| {
                    div()
                        .small()
                        .text_color(rgb(palette.muted))
                        .child(note.to_owned())
                }))
                .when(!line.chips.is_empty(), |d| {
                    d.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(S1))
                            .children(line.chips.iter().map(|chip| {
                                div()
                                    .px(px(6.))
                                    .rounded(px(RADIUS_SMALL))
                                    .bg(rgb(palette.line))
                                    .caption()
                                    .child(chip.to_string())
                            })),
                    )
                }),
        )
}

pub(in crate::shell) fn standing(standing: Standing, palette: &Palette) -> Div {
    let which = match standing {
        Standing::You | Standing::Checked => Icon::Check,
        Standing::Written | Standing::Guess => Icon::Sparkle,
        Standing::Key => Icon::Steps,
        Standing::Comment | Standing::Nothing => Icon::Database,
    };
    div()
        .w(px(MARK))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(6.))
        .small()
        .text_color(rgb(palette.muted))
        .child(icon(which, ICON_SMALL, palette.muted))
        .child(standing.words())
}

/// "3 things only you would know", with what led to each.
fn questions(known: &Known, palette: &Palette, cx: &Context<Meaning>) -> Div {
    let n = u64::try_from(known.asks.len()).unwrap_or(u64::MAX);
    card(palette)
        .bg(rgb(palette.dock))
        .border_color(rgb(palette.chip))
        .child(
            div()
                .h(px(CARD_ROW + S3))
                .pl(px(S4))
                .pr(px(S2 + 2.))
                .flex()
                .items_center()
                .justify_between()
                .child(div().body().semibold().child(format!(
                    "{} only you would know",
                    units::count(n, "thing", "things")
                )))
                .child(
                    Button::new(
                        "meaning-answer",
                        if n == 1 { "Answer it" } else { "Answer them" },
                    )
                    .kind(Kind::Primary)
                    .render(palette)
                    .debug_selector(|| "meaning-answer".to_owned())
                    .on_click(cx.listener(|view, _, _, cx| view.ask(cx))),
                ),
        )
        .children(known.asks.iter().map(|ask| {
            div()
                .min_h(px(CARD_ROW))
                .px(px(S4))
                .py(px(S1))
                .flex()
                .items_center()
                .gap(px(S4))
                .border_t_1()
                .border_color(rgb(palette.chip))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .body()
                        .medium()
                        .child(ask.ask.to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .body()
                        .text_color(rgb(palette.muted))
                        .children(ask.why.as_ref().map(ToString::to_string)),
                )
        }))
}

/// A row of a card: what it is, what is said of it, and who said so.
fn row(name: Div, said: Div, mark: Option<Standing>, palette: &Palette) -> Div {
    div()
        .px(px(S4))
        .py(px(S2))
        .flex()
        .items_center()
        .gap(px(S3))
        .border_t_1()
        .border_color(rgb(palette.line))
        .child(name.w(px(NAME)).flex_none().overflow_hidden())
        .child(said.flex_1().min_w_0())
        .child(match mark {
            Some(mark) => standing(mark, palette),
            None => div().w(px(MARK)).flex_none(),
        })
}

/// "Words people use here": each word, what it covers and its SQL.
fn words(known: &Known, palette: &Palette, cx: &Context<Meaning>) -> Div {
    let database = Ledger::database();
    card(palette)
        .child(
            div()
                .h(px(CARD_ROW + S1))
                .px(px(S4))
                .flex()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .body()
                        .semibold()
                        .child("Words people use here"),
                )
                .child(
                    Button::new("meaning-word-add", "Add")
                        .icon(Icon::Plus)
                        .kind(Kind::Quiet)
                        .render(palette)
                        .debug_selector(|| "meaning-word-add".to_owned())
                        .on_click(cx.listener(|view, _, _, cx| view.open_word(None, cx))),
                ),
        )
        .when(known.database.terms.is_empty(), |d| {
            d.child(
                div()
                    .px(px(S4))
                    .py(px(S3))
                    .border_t_1()
                    .border_color(rgb(palette.line))
                    .child(muted(
                        "What your team means by revenue, or late: said once, read the same way in every answer."
                            .to_owned(),
                        palette,
                    )),
            )
        })
        .children(known.database.terms.iter().enumerate().map(|(at, term)| {
            // The press's own copy.
            let name: Box<str> = term.name.as_str().into();
            let mark = match known.ledger.mark(&database, &term_key(term)) {
                // Nothing checks a word: until a person says so, a guess.
                Some(mark) if mark.source == Source::Drafted => Standing::Guess,
                _ => Standing::You,
            };
            row(
                div().body().medium().child(term.name.to_string()),
                div()
                    .child(div().body().child(term.means.to_string()))
                    .child(
                        div()
                            .mono()
                            .truncate()
                            .text_color(rgb(palette.muted))
                            .child(term.sql.to_string()),
                    ),
                Some(mark),
                palette,
            )
            .id(("meaning-word", at))
            .debug_selector(move || format!("meaning-word-{at}"))
            .cursor_pointer()
            .hover(|row| row.bg(rgb(palette.hover)))
            .on_click(cx.listener(move |view, _, _, cx| view.open_word(Some(&name), cx)))
        }))
}

/// What every answer follows, as the person said it.
fn rules(known: &Known, palette: &Palette) -> Div {
    card(palette)
        .child(
            div()
                .h(px(CARD_ROW + S1))
                .px(px(S4))
                .flex()
                .items_center()
                .child(div().body().semibold().child("Every answer follows")),
        )
        .children(known.database.rules.iter().map(|rule| {
            div()
                .px(px(S4))
                .py(px(S2))
                .border_t_1()
                .border_color(rgb(palette.line))
                .body()
                .child(rule.to_string())
        }))
}

/// How many of a schema's tables are described, while nobody has said
/// what it holds.
fn schema_words(described: usize, of: usize) -> String {
    match described {
        0 => "Not described".to_owned(),
        n if n == of => "Its tables are described".to_owned(),
        n => {
            let of = units::count(u64::try_from(of).unwrap_or(u64::MAX), "table", "tables");
            format!("{n} of {of} described")
        }
    }
}

/// Each schema and what it holds.
fn schemas(known: &Known, palette: &Palette, cx: &Context<Meaning>) -> Div {
    let rows = known.schemas.iter().enumerate().map(|(at, schema)| {
        let described = schema
            .tables
            .iter()
            .filter(|name| known.facts.get(name).is_some_and(|f| !f.is_empty()))
            .count();
        let holds = known.holds.get(&schema.name).and_then(|h| h.holds.as_ref());
        let mark = known.ledger.mark(&Name::new(&schema.name, ""), HOLDS);
        let mark = holds.map(|_| match mark {
            Some(mark) if mark.source == Source::Drafted => Standing::Written,
            _ => Standing::You,
        });
        let said = match holds {
            Some(holds) => div().body().child(holds.to_string()),
            None => div()
                .body()
                .text_color(rgb(palette.muted))
                .child(schema_words(described, schema.tables.len())),
        };
        let tables = units::count(
            u64::try_from(schema.tables.len()).unwrap_or(u64::MAX),
            "table",
            "tables",
        );
        let name = div()
            .child(div().mono().truncate().child(schema.name.to_string()))
            .child(div().caption().text_color(rgb(palette.muted)).child(tables));
        // The press's own copy.
        let about = Box::clone(&schema.name);
        row(name, said, mark, palette)
            .when(at == 0, Styled::border_t_0)
            .id(("meaning-schema", at))
            .debug_selector(move || format!("meaning-schema-{at}"))
            .cursor_pointer()
            .hover(|row| row.bg(rgb(palette.hover)))
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(MeaningEvent::About(Box::clone(&about)));
            }))
    });
    card(palette).children(rows)
}

pub(super) fn card(palette: &Palette) -> Div {
    div()
        .flex_none()
        .flex()
        .flex_col()
        .rounded(px(RADIUS_LARGE))
        .overflow_hidden()
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.work))
}

/// Who answers, asked for in place, and the way out of it.
pub(super) fn who_card(
    who: Entity<setup::Setup>,
    not_now: impl IntoElement,
    palette: &Palette,
) -> Div {
    card(palette)
        .relative()
        .p(px(S4))
        .child(who)
        .child(div().absolute().top(px(S3)).right(px(S3)).child(not_now))
}

pub(super) fn not_now(palette: &Palette) -> Stateful<Div> {
    Button::new("who-cancel", "Not now")
        .kind(Kind::Quiet)
        .render(palette)
        .debug_selector(|| "who-cancel".to_owned())
}

fn muted(text: String, palette: &Palette) -> Div {
    div()
        .small()
        .text_color(rgb(palette.muted))
        .child(SharedString::from(text))
}

fn tick(on: bool, palette: &Palette) -> Div {
    div()
        .size(px(ICON))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(RADIUS_SMALL))
        .border_1()
        .border_color(rgb(if on { palette.accent } else { palette.strong }))
        .when(on, |d| {
            d.bg(rgb(palette.accent))
                .child(icon(Icon::Check, ICON_SMALL, palette.on_accent))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_schema_is_described_only_when_every_table_is() {
        assert_eq!(schema_words(0, 7), "Not described");
        assert_eq!(schema_words(1, 7), "1 of 7 tables described");
        assert_eq!(schema_words(7, 7), "Its tables are described");
        assert_eq!(schema_words(0, 0), "Not described");
    }
}
