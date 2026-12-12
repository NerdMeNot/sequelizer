//! Database › Knowledge's own facts (K6): where times and money are kept,
//! the test data every answer leaves out, and the team's terms, each as
//! SQL. Shown as fields and edited on a form, never as free text. And
//! Try a question (K9): which tables a question would pick and why, and
//! which of their facts would go, worked out on this Mac with nothing
//! sent.

use std::time::SystemTime;

use gpui::{
    Context, Div, Entity, ParentElement as _, SharedString, Styled as _, Subscription, Window, div,
    prelude::*, px, rgb,
};
use sequelizer_context::facts::form::{DatabaseForm, DatabaseSlot, TermForm, TestForm};
use sequelizer_context::facts::{self, DatabaseFacts, Unit};
use sequelizer_context::{Budget, Name};
use sequelizer_store::{Scope, Write};

use super::{DatabaseView, Ready, head};
use crate::field::{FieldEvent, TextField};
use crate::local::Local;
use crate::shell::table::card;
use crate::theme::size::{RADIUS, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind, badge, segmented};

/// The database's form while it is open.
pub(super) struct AboutForm {
    time: Entity<TextField>,
    reported: Entity<TextField>,
    money: Option<Unit>,
    /// The month the business's year starts in, 1 to 12.
    year_starts: Option<u8>,
    currency: Entity<TextField>,
    tests: Vec<[Entity<TextField>; 3]>,
    terms: Vec<[Entity<TextField>; 3]>,
    wrong: Vec<(DatabaseSlot, String)>,
    changes: Vec<Subscription>,
}

fn field(
    text: &str,
    hint: &'static str,
    mono: bool,
    appearance: Appearance,
    subs: &mut Vec<Subscription>,
    cx: &mut Context<DatabaseView>,
) -> Entity<TextField> {
    let made = cx.new(|cx| {
        let field = TextField::new(text, cx)
            .with_placeholder(hint)
            .with_appearance(appearance);
        if mono { field.mono() } else { field }
    });
    subs.push(cx.subscribe(&made, |_, _, event: &FieldEvent, cx| {
        if *event == FieldEvent::Changed {
            cx.notify();
        }
    }));
    made
}

const TEST_HINTS: [(&str, bool); 3] = [
    ("public.customers", true),
    ("id > 50", true),
    ("internal test accounts", false),
];
const TERM_HINTS: [(&str, bool); 3] = [
    ("Revenue", false),
    ("SUM(total_cents) FILTER (WHERE status = 'delivered')", true),
    ("Delivered orders' totals, before refunds", false),
];

impl AboutForm {
    fn new(facts: &DatabaseFacts, appearance: Appearance, cx: &mut Context<DatabaseView>) -> Self {
        let form = DatabaseForm::of(facts);
        let mut subs = Vec::new();
        let time = field(&form.time, "UTC", true, appearance, &mut subs, cx);
        let reported = field(
            &form.reported,
            "Europe/Berlin",
            true,
            appearance,
            &mut subs,
            cx,
        );
        let currency = field(&form.currency, "EUR", true, appearance, &mut subs, cx);
        let tests = form
            .test_data
            .iter()
            .map(|t| {
                row(
                    [&t.table, &t.keep, &t.why],
                    TEST_HINTS,
                    appearance,
                    &mut subs,
                    cx,
                )
            })
            .collect();
        let terms = form
            .terms
            .iter()
            .map(|t| {
                row(
                    [&t.name, &t.sql, &t.means],
                    TERM_HINTS,
                    appearance,
                    &mut subs,
                    cx,
                )
            })
            .collect();
        Self {
            time,
            reported,
            money: form.money,
            year_starts: form.year_starts,
            currency,
            tests,
            terms,
            wrong: Vec::new(),
            changes: subs,
        }
    }

    fn form(&self, cx: &gpui::App) -> DatabaseForm {
        // Each field's text is copied into the form's own values.
        let text = |field: &Entity<TextField>| field.read(cx).text().to_owned();
        DatabaseForm {
            year_starts: self.year_starts,
            time: text(&self.time),
            reported: text(&self.reported),
            money: self.money,
            currency: if self.money.is_some() {
                text(&self.currency)
            } else {
                String::new()
            },
            test_data: self
                .tests
                .iter()
                .map(|[table, keep, why]| TestForm {
                    table: text(table),
                    keep: text(keep),
                    why: text(why),
                })
                .collect(),
            terms: self
                .terms
                .iter()
                .map(|[name, sql, means]| TermForm {
                    name: text(name),
                    sql: text(sql),
                    means: text(means),
                })
                .collect(),
        }
    }

    fn wrong(&self, slot: DatabaseSlot) -> Option<&str> {
        self.wrong
            .iter()
            .find(|(s, _)| *s == slot)
            .map(|(_, why)| why.as_str())
    }
}

fn row(
    texts: [&str; 3],
    hints: [(&'static str, bool); 3],
    appearance: Appearance,
    subs: &mut Vec<Subscription>,
    cx: &mut Context<DatabaseView>,
) -> [Entity<TextField>; 3] {
    let [a, b, c] = texts;
    let [(ha, ma), (hb, mb), (hc, mc)] = hints;
    [
        field(a, ha, ma, appearance, subs, cx),
        field(b, hb, mb, appearance, subs, cx),
        field(c, hc, mc, appearance, subs, cx),
    ]
}

/// A field with what is wrong with it under it.
fn input(field: &Entity<TextField>, wrong: Option<&str>, palette: &Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .when(wrong.is_some(), |d| {
            d.rounded(px(RADIUS))
                .border_1()
                .border_color(rgb(palette.danger))
        })
        // An entity handle is a cheap reference.
        .child(field.clone())
        .children(wrong.map(|why| {
            // The message's own copy, to draw.
            div()
                .caption()
                .text_color(rgb(palette.danger))
                .child(SharedString::from(why.to_owned()))
        }))
}

fn pair(label: &'static str, value: Div, palette: &Palette) -> Div {
    div()
        .flex()
        .items_start()
        .gap(px(S3))
        .px(px(S4))
        .py(px(S1))
        .child(
            div()
                .w(px(110.))
                .flex_none()
                .text_color(rgb(palette.muted))
                .child(label),
        )
        .child(div().flex_1().min_w_0().child(value))
}

impl DatabaseView {
    fn about_facts(ready: &Ready) -> DatabaseFacts {
        ready.known.about_facts.clone().unwrap_or_default()
    }

    pub(super) fn edit_about(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let super::Read::Ready(ready) = &self.read else {
            return;
        };
        let form = AboutForm::new(&Self::about_facts(ready), self.appearance, cx);
        window.focus(&gpui::Focusable::focus_handle(form.time.read(cx), cx), cx);
        self.about = Some(form);
        cx.notify();
    }

    fn save_about(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &self.about else {
            return;
        };
        match form.form(cx).build() {
            Ok(facts) => self.write_about(facts.to_yaml(), cx),
            Err(wrong) => {
                if let Some(form) = &mut self.about {
                    form.wrong = wrong;
                }
                cx.notify();
            }
        }
    }

    /// Keeps the database's facts as a new version, then reads the page
    /// again.
    fn write_about(&self, text: String, cx: &Context<Self>) {
        let Some(local) = cx.try_global::<Local>() else {
            return;
        };
        let key = sequelizer_store::database_key(self.group.0);
        let writing = local.ask(move |store| {
            store.write_knowledge(
                Scope {
                    connection: &key,
                    database: "",
                },
                None,
                Write {
                    text: &text,
                    shape: None,
                    by_ai: false,
                    what: "You edited the database's facts",
                    at: SystemTime::now(),
                },
            )
        });
        cx.spawn(async move |view, cx| {
            let wrote = writing.await;
            view.update(cx, |view, cx| {
                view.about_failed = match wrote {
                    Some(Ok(_)) => None,
                    Some(Err(error)) => Some(error.to_string().into()),
                    None => Some("Sequelizer's own file isn't open.".into()),
                };
                view.about = None;
                view.load(cx);
            })
            .ok();
        })
        .detach();
    }

    fn add_test(&mut self, cx: &mut Context<Self>) {
        let appearance = self.appearance;
        let Some(mut form) = self.about.take() else {
            return;
        };
        let mut subs = Vec::new();
        form.tests
            .push(row(["", "", ""], TEST_HINTS, appearance, &mut subs, cx));
        form.changes.extend(subs);
        self.about = Some(form);
        cx.notify();
    }

    fn add_term(&mut self, cx: &mut Context<Self>) {
        let appearance = self.appearance;
        let Some(mut form) = self.about.take() else {
            return;
        };
        let mut subs = Vec::new();
        form.terms
            .push(row(["", "", ""], TERM_HINTS, appearance, &mut subs, cx));
        form.changes.extend(subs);
        self.about = Some(form);
        cx.notify();
    }

    pub(super) fn about_card(&self, ready: &Ready, palette: &Palette, cx: &Context<Self>) -> Div {
        if let Some(form) = &self.about {
            return Self::about_form(form, palette, cx);
        }
        let edit = Button::new(
            "about-edit",
            if ready.known.about.is_some() {
                "Edit"
            } else {
                "Fill in"
            },
        )
        .small()
        .render(palette)
        .on_click(cx.listener(|view, _, window, cx| view.edit_about(window, cx)));
        let body = match (&ready.known.about_facts, &ready.known.about) {
            (Some(facts), _) => Self::about_facts_view(facts, palette),
            (None, Some(text)) => div()
                .flex()
                .flex_col()
                .child(div().px(px(S4)).py(px(S2)).small().text_color(rgb(palette.warning)).child(
                    "Written before knowledge became facts: questions still get it whole. Edit to fill in the fields; the text stays in History.",
                ))
                .child(div().px(px(S4)).pb(px(S3)).child(crate::markdown::view(text, 0, palette))),
            (None, None) => div()
                .px(px(S4))
                .py(px(S3))
                .text_color(rgb(palette.muted))
                .child("Nothing said about the database as a whole yet: where times and money are kept, the test data to leave out, and what your team's words mean. It goes with every question."),
        };
        card(palette)
            .child(
                head(
                    "The database",
                    "Goes with every question, on every environment",
                    palette,
                )
                .child(edit),
            )
            .children(self.about_failed.as_ref().map(|why| {
                div()
                    .px(px(S4))
                    .text_color(rgb(palette.danger))
                    .child(format!("That wasn't kept: {why}"))
            }))
            .child(
                div()
                    .border_t_1()
                    .border_color(rgb(palette.line))
                    .py(px(S2))
                    .child(body),
            )
    }

    fn about_facts_view(facts: &DatabaseFacts, palette: &Palette) -> Div {
        let time = facts.time.as_ref().map(|t| match &t.reported {
            Some(reported) => format!("Stored in {}; reported in {reported}.", t.stored),
            None => format!("Stored in {}.", t.stored),
        });
        let money = facts.money.map(|(unit, currency)| match currency {
            Some(currency) => format!(
                "{} · {currency}, unless a column says otherwise.",
                unit.key()
            ),
            None => format!("{}, unless a column says otherwise.", unit.key()),
        });
        div()
            .flex()
            .flex_col()
            .children(time.map(|t| pair("Times", div().child(t), palette)))
            .children(money.map(|m| pair("Money", div().child(m), palette)))
            .children(facts.year_starts.and_then(month_word).map(|month| {
                pair(
                    "Year",
                    div().child(format!("Starts in {month}: quarters and years follow it.")),
                    palette,
                )
            }))
            .children(facts.test_data.iter().map(|t| {
                pair(
                    "Test data",
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(S2))
                        .child(
                            div()
                                .mono()
                                .small()
                                .child(format!("{}: keep {}", t.table, t.filter.keep)),
                        )
                        .child(
                            div()
                                .text_color(rgb(palette.muted))
                                .child(t.filter.why.to_string()),
                        ),
                    palette,
                )
            }))
            .children(facts.terms.iter().map(|t| {
                pair(
                    "Term",
                    div()
                        .flex()
                        .flex_col()
                        .child(div().semibold().child(t.name.to_string()))
                        .child(div().mono().small().child(t.sql.to_string()))
                        .child(
                            div()
                                .small()
                                .text_color(rgb(palette.muted))
                                .child(t.means.to_string()),
                        ),
                    palette,
                )
            }))
    }

    fn about_form(form: &AboutForm, palette: &Palette, cx: &Context<Self>) -> Div {
        let money = form.money;
        let units = [
            (None, "Not said", None),
            (Some(Unit::Cents), "Cents", None),
            (Some(Unit::Money), "Whole units", None),
        ];
        card(palette)
            .border_color(rgb(palette.focus))
            .child(
                head(
                    "The database",
                    "Fields only; each line at most 140 characters",
                    palette,
                )
                .child(
                    Button::new("about-cancel", "Cancel")
                        .kind(Kind::Quiet)
                        .small()
                        .render(palette)
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.about = None;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("about-save", "Save")
                        .kind(Kind::Primary)
                        .small()
                        .render(palette)
                        .on_click(cx.listener(|view, _, _, cx| view.save_about(cx))),
                ),
            )
            .child(
                div()
                    .px(px(S4))
                    .py(px(S3))
                    .border_t_1()
                    .border_color(rgb(palette.line))
                    .flex()
                    .items_start()
                    .gap(px(S3))
                    .child(
                        div()
                            .w(px(110.))
                            .text_color(rgb(palette.muted))
                            .child("Times"),
                    )
                    .child(div().w(px(120.)).child(input(
                        &form.time,
                        form.wrong(DatabaseSlot::Time),
                        palette,
                    )))
                    .child(
                        div()
                            .pt(px(5.))
                            .small()
                            .text_color(rgb(palette.muted))
                            .child("reported in"),
                    )
                    .child(div().w(px(160.)).child(input(
                        &form.reported,
                        form.wrong(DatabaseSlot::Reported),
                        palette,
                    ))),
            )
            .child(
                div()
                    .px(px(S4))
                    .pb(px(S3))
                    .flex()
                    .items_start()
                    .gap(px(S3))
                    .child(
                        div()
                            .w(px(110.))
                            .text_color(rgb(palette.muted))
                            .child("Money"),
                    )
                    .child(segmented(
                        palette,
                        "about-money",
                        units,
                        money,
                        cx,
                        |view: &mut Self, unit, _, cx| {
                            if let Some(form) = &mut view.about {
                                form.money = unit;
                            }
                            cx.notify();
                        },
                    ))
                    .when(money.is_some(), |d| {
                        d.child(div().w(px(70.)).child(input(
                            &form.currency,
                            form.wrong(DatabaseSlot::Currency),
                            palette,
                        )))
                    }),
            )
            .child(Self::rest(form, palette, cx))
    }

    /// The form below its times and money: the year, and the lists.
    fn rest(form: &AboutForm, palette: &Palette, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .child(Self::year_row(form, palette, cx))
            .child(Self::about_lists(form, palette, cx))
    }

    /// When the business's year starts: the usual months, and the one
    /// said if it is another.
    fn year_row(form: &AboutForm, palette: &Palette, cx: &Context<Self>) -> Div {
        const USUAL: [u8; 5] = [1, 2, 4, 7, 10];
        let picked = form.year_starts;
        let extra = picked.filter(|m| !USUAL.contains(m));
        let choices = std::iter::once((None, "Not said".to_owned(), None)).chain(
            USUAL
                .into_iter()
                .chain(extra)
                .filter_map(|m| Some((Some(m), short_month(m)?, None))),
        );
        div()
            .px(px(S4))
            .pb(px(S3))
            .flex()
            .items_start()
            .gap(px(S3))
            .child(
                div()
                    .w(px(110.))
                    .text_color(rgb(palette.muted))
                    .child("Year starts in"),
            )
            .child(segmented(
                palette,
                "about-year",
                choices,
                picked,
                cx,
                |view: &mut Self, month, _, cx| {
                    if let Some(form) = &mut view.about {
                        form.year_starts = month;
                    }
                    cx.notify();
                },
            ))
    }

    fn about_lists(form: &AboutForm, palette: &Palette, cx: &Context<Self>) -> Div {
        let remove = |id, at, tests| remove_button(id, at, tests, palette, cx);
        div()
            .flex()
            .flex_col()
            .child(section("Test data to leave out", palette))
            .children(
                form.tests
                    .iter()
                    .enumerate()
                    .map(|(at, [table, keep, why])| {
                        div()
                            .px(px(S4))
                            .py(px(S1))
                            .flex()
                            .items_start()
                            .gap(px(S2))
                            .child(div().w(px(170.)).child(input(
                                table,
                                form.wrong(DatabaseSlot::TestTable(at)),
                                palette,
                            )))
                            .child(div().w(px(170.)).child(input(
                                keep,
                                form.wrong(DatabaseSlot::TestKeep(at)),
                                palette,
                            )))
                            .child(div().flex_1().min_w_0().child(input(
                                why,
                                form.wrong(DatabaseSlot::TestWhy(at)),
                                palette,
                            )))
                            .child(remove(("about-drop-test", at), at, true))
                    }),
            )
            .child(
                div().px(px(S4)).py(px(S1)).child(
                    Button::new("about-add-test", "Add test data")
                        .kind(Kind::Quiet)
                        .small()
                        .render(palette)
                        .on_click(cx.listener(|view, _, _, cx| view.add_test(cx))),
                ),
            )
            .child(section("Terms", palette))
            .children(
                form.terms
                    .iter()
                    .enumerate()
                    .map(|(at, [name, sql, means])| {
                        div()
                            .px(px(S4))
                            .py(px(S1))
                            .flex()
                            .flex_col()
                            .gap(px(S1))
                            .child(
                                div()
                                    .flex()
                                    .items_start()
                                    .gap(px(S2))
                                    .child(div().w(px(170.)).child(input(
                                        name,
                                        form.wrong(DatabaseSlot::TermName(at)),
                                        palette,
                                    )))
                                    .child(div().flex_1().min_w_0().child(input(
                                        means,
                                        form.wrong(DatabaseSlot::TermMeans(at)),
                                        palette,
                                    )))
                                    .child(remove(("about-drop-term", at), at, false)),
                            )
                            .child(input(sql, form.wrong(DatabaseSlot::TermSql(at)), palette))
                    }),
            )
            .child(
                div().px(px(S4)).py(px(S1)).pb(px(S3)).child(
                    Button::new("about-add-term", "Add a term")
                        .kind(Kind::Quiet)
                        .small()
                        .render(palette)
                        .on_click(cx.listener(|view, _, _, cx| view.add_term(cx))),
                ),
            )
    }

    /// Try a question: the tables it would pick from this window's
    /// catalog, why, and which of their facts would go. Nothing is sent.
    pub(super) fn try_card(&self, ready: &Ready, palette: &Palette, cx: &Context<Self>) -> Div {
        let question = self.trying.read(cx).text().trim();
        let described: Vec<(&Name, &str)> = ready
            .known
            .tables
            .iter()
            .filter(|k| !k.words.is_empty())
            .map(|k| (&k.table, k.words.as_str()))
            .collect();
        let picks = match (&ready.catalog, question.is_empty()) {
            (Some(catalog), false) => {
                sequelizer_context::picks(catalog, question, Budget::default(), &described)
            }
            _ => Vec::new(),
        };
        let terms = ready
            .known
            .about_facts
            .as_ref()
            .map_or_default(|facts| facts::terms_in(facts, question));
        let rows = picks
            .iter()
            .map(|pick| pick_row(pick, ready, question, &terms, palette));
        let empty = match (&ready.catalog, question.is_empty()) {
            (None, _) => Some("This window's catalog isn't read yet."),
            (Some(_), true) => Some("Type a question to see which tables would go with it."),
            (Some(_), false) if picks.is_empty() => {
                Some("No table matches, and none is used enough to go instead.")
            }
            _ => None,
        };
        card(palette)
            .child(head(
                "Try a question",
                "Which tables would go, and why. Nothing is sent: it runs on this Mac.",
                palette,
            ))
            .child(div().px(px(S4)).pb(px(S3)).child(self.trying.clone()))
            .when(!terms.is_empty(), |d| {
                d.child(
                    div()
                        .px(px(S4))
                        .pb(px(S2))
                        .flex()
                        .gap(px(S1))
                        .child(
                            div()
                                .small()
                                .text_color(rgb(palette.muted))
                                .child("Terms it uses:"),
                        )
                        .children(
                            terms
                                .iter()
                                .map(|t| badge(t.name.to_string(), palette.accent)),
                        ),
                )
            })
            .children(empty.map(|why| {
                div()
                    .px(px(S4))
                    .py(px(S3))
                    .border_t_1()
                    .border_color(rgb(palette.line))
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(why)
            }))
            .children(rows)
    }
}

/// One table Try a question would pick: why, and what of it would go.
fn pick_row(
    pick: &sequelizer_context::Pick,
    ready: &Ready,
    question: &str,
    terms: &[&facts::Term],
    palette: &Palette,
) -> Div {
    let facts = ready
        .known
        .tables
        .iter()
        .find(|k| k.table == pick.name)
        .and_then(|k| k.facts.as_ref());
    let sql: Vec<&str> = std::iter::once(question)
        .chain(terms.iter().map(|t| &*t.sql))
        .collect();
    let touched = facts.map(|f| match facts::touched(f, &sql) {
        facts::Touch::Columns(names) if names.is_empty() => {
            "what a row is, filters and warnings".to_owned()
        }
        facts::Touch::Columns(names) => format!("those, and {}", names.join(", ")),
        facts::Touch::All => "every fact".to_owned(),
    });
    let sent = match (pick.sent, touched) {
        (true, Some(touched)) => format!("Card and facts: {touched}"),
        (true, None) => "Card only: nothing described".to_owned(),
        (false, _) => "Not sent: the budget ran out. The model can ask for it.".to_owned(),
    };
    let why = if pick.why.is_empty() {
        "—".to_owned()
    } else {
        pick.why
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ")
    };
    div()
        .px(px(S4))
        .py(px(S2))
        .border_t_1()
        .border_color(rgb(palette.line))
        .flex()
        .items_start()
        .gap(px(S3))
        .when(!pick.sent, |d| d.opacity(0.6))
        .child(
            div()
                .w(px(180.))
                .flex_none()
                .mono()
                .small()
                .truncate()
                .child(pick.name.to_string()),
        )
        .child(div().flex_1().min_w_0().small().child(why))
        .child(
            div()
                .w(px(260.))
                .flex_none()
                .small()
                .text_color(rgb(if pick.sent {
                    palette.work_text
                } else {
                    palette.muted
                }))
                .child(sent),
        )
}

fn section(title: &'static str, palette: &Palette) -> Div {
    div()
        .px(px(S4))
        .pt(px(S2))
        .border_t_1()
        .border_color(rgb(palette.line))
        .semibold()
        .child(title)
}

/// Remove, on a row of test data (`tests`) or a term.
fn remove_button(
    id: (&'static str, usize),
    at: usize,
    tests: bool,
    palette: &Palette,
    cx: &Context<DatabaseView>,
) -> gpui::Stateful<Div> {
    Button::new(id, "Remove")
        .kind(Kind::Quiet)
        .small()
        .render(palette)
        .on_click(cx.listener(move |view: &mut DatabaseView, _, _, cx| {
            if let Some(form) = &mut view.about {
                let list = if tests {
                    &mut form.tests
                } else {
                    &mut form.terms
                };
                if at < list.len() {
                    list.remove(at);
                }
            }
            cx.notify();
        }))
}

/// A month's name as a sentence has it: "April".
fn month_word(month: u8) -> Option<String> {
    let name = facts::month_name(month)?;
    let mut letters = name.chars();
    let first = letters.next()?;
    Some(first.to_uppercase().chain(letters).collect())
}

/// A month's first three letters: "Apr".
fn short_month(month: u8) -> Option<String> {
    Some(month_word(month)?.chars().take(3).collect())
}
