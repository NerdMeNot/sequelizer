//! Editing a table's facts: a form, never free text. Each line is one
//! field of at most 140 characters, a unit or a kind is picked from a
//! menu, and a flag is a toggle. Saving builds the facts and checks them
//! against the table (`sequelizer_context::facts::form`); a wrong field is
//! marked under itself and nothing is kept until all are right.

use gpui::{
    Context, Div, Entity, Focusable as _, ParentElement as _, SharedString, Styled as _,
    Subscription, Window, anchored, deferred, div, prelude::*, px, rgb,
};
use sequelizer_context::Table;
use sequelizer_context::facts::form::{
    ColumnForm, FilterForm, Form, JoinForm, Slot, WatchForm, Wrong,
};
use sequelizer_context::facts::{self, Facts, Kind as WatchKind, LINE_CHARS, Unit};

use super::{KnowledgeView, card};
use crate::field::{FieldEvent, TextField};
use crate::theme::size::{RADIUS, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind, menu_panel, menu_row};

/// A menu open on the form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Menu {
    /// A column's unit, by its row.
    Unit(usize),
    /// A warning's kind, by its row.
    Kind(usize),
}

struct ColumnFields {
    name: Box<str>,
    type_name: Box<str>,
    means: Entity<TextField>,
    unit: Option<Unit>,
    /// Shown when the unit is money.
    currency: Entity<TextField>,
    /// Stored and reported zones, for a column that holds a time.
    time: Option<(Entity<TextField>, Entity<TextField>)>,
    codes: Entity<TextField>,
    personal: bool,
    avoid: bool,
    also: Vec<Box<str>>,
}

struct WatchFields {
    kind: WatchKind,
    columns: Entity<TextField>,
    line: Entity<TextField>,
}

/// The form while it is open: a field per line, the picks, and what the
/// last save found wrong.
pub(super) struct FormFields {
    row: Entity<TextField>,
    per: Entity<TextField>,
    deprecated: bool,
    instead: Entity<TextField>,
    leave_out: Vec<(Entity<TextField>, Entity<TextField>)>,
    columns: Vec<ColumnFields>,
    watch: Vec<WatchFields>,
    joins: Vec<(Entity<TextField>, Entity<TextField>, Entity<TextField>)>,
    wrong: Vec<Wrong>,
    pub(super) menu: Option<Menu>,
    /// Each field's typing redraws the form, for its count.
    changes: Vec<Subscription>,
}

/// A field made by the form: its text, a placeholder, mono for SQL and
/// names.
fn field(
    text: &str,
    placeholder: &'static str,
    mono: bool,
    appearance: Appearance,
    subs: &mut Vec<Subscription>,
    cx: &mut Context<KnowledgeView>,
) -> Entity<TextField> {
    let made = cx.new(|cx| {
        let field = TextField::new(text, cx)
            .with_placeholder(placeholder)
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

impl FormFields {
    /// The form for `facts` about `table`.
    pub(super) fn new(
        facts: &Facts,
        table: &Table,
        appearance: Appearance,
        cx: &mut Context<KnowledgeView>,
    ) -> Self {
        let form = Form::of(facts, table);
        let mut subs = Vec::new();
        let mut make =
            |text: &str, hint: &'static str, mono: bool, cx: &mut Context<KnowledgeView>| {
                field(text, hint, mono, appearance, &mut subs, cx)
            };
        let row = make(&form.row, "One checkout by a customer.", false, cx);
        let per = make(&form.per, "id", true, cx);
        let instead = make(&form.instead, "Use orders_v2 instead.", false, cx);
        let leave_out = form
            .leave_out
            .iter()
            .map(|f| {
                (
                    make(&f.keep, "customer_id > 50", true, cx),
                    make(&f.why, "internal test accounts", false, cx),
                )
            })
            .collect();
        let columns = form
            .columns
            .iter()
            .map(|c| ColumnFields {
                name: c.name.clone(),
                type_name: c.type_name.clone(),
                means: make(
                    &c.means,
                    "What it holds, where the name doesn't say",
                    false,
                    cx,
                ),
                unit: c.unit,
                currency: make(&c.currency, "EUR", true, cx),
                time: (facts::holds_time(&c.type_name) || !c.time.is_empty()).then(|| {
                    (
                        make(&c.time, "UTC", true, cx),
                        make(&c.reported, "Reported in…", true, cx),
                    )
                }),
                codes: make(&c.codes, "value = meaning; value = meaning", false, cx),
                personal: c.personal,
                avoid: c.avoid,
                also: c.also.clone(),
            })
            .collect();
        let watch = form
            .watch
            .iter()
            .map(|w| WatchFields {
                kind: w.kind,
                columns: make(&w.columns, "columns", true, cx),
                line: make(&w.line, "What to watch out for, in a line", false, cx),
            })
            .collect();
        let joins = form
            .joins
            .iter()
            .map(|j| {
                (
                    make(&j.column, "column", true, cx),
                    make(&j.to, "schema.table.column", true, cx),
                    make(&j.note, "A note, if it needs one", false, cx),
                )
            })
            .collect();
        Self {
            row,
            per,
            deprecated: form.deprecated,
            instead,
            leave_out,
            columns,
            watch,
            joins,
            wrong: Vec::new(),
            menu: None,
            changes: subs,
        }
    }

    /// What the fields say now.
    fn form(&self, cx: &gpui::App) -> Form {
        // Each field's text is copied into the form's own values.
        let text = |field: &Entity<TextField>| field.read(cx).text().to_owned();
        Form {
            row: text(&self.row),
            per: text(&self.per),
            deprecated: self.deprecated,
            instead: text(&self.instead),
            leave_out: self
                .leave_out
                .iter()
                .map(|(keep, why)| FilterForm {
                    keep: text(keep),
                    why: text(why),
                })
                .collect(),
            columns: self
                .columns
                .iter()
                .map(|c| ColumnForm {
                    name: c.name.clone(),
                    type_name: c.type_name.clone(),
                    means: text(&c.means),
                    unit: c.unit,
                    currency: if c.unit.is_some_and(Unit::is_money) {
                        text(&c.currency)
                    } else {
                        String::new()
                    },
                    time: c.time.as_ref().map_or_else(String::new, |(t, _)| text(t)),
                    reported: c.time.as_ref().map_or_else(String::new, |(_, r)| text(r)),
                    codes: text(&c.codes),
                    personal: c.personal,
                    avoid: c.avoid,
                    also: c.also.clone(),
                })
                .collect(),
            watch: self
                .watch
                .iter()
                .map(|w| WatchForm {
                    kind: w.kind,
                    columns: text(&w.columns),
                    line: text(&w.line),
                })
                .collect(),
            joins: self
                .joins
                .iter()
                .map(|(column, to, note)| JoinForm {
                    column: text(column),
                    to: text(to),
                    note: text(note),
                })
                .collect(),
        }
    }

    fn wrong(&self, slot: Slot) -> Option<&str> {
        self.wrong
            .iter()
            .find(|w| w.slot == slot)
            .map(|w| w.why.as_str())
    }
}

impl KnowledgeView {
    /// Opens the form on today's facts (or none).
    pub(super) fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(table) = self.table.clone() else {
            return;
        };
        if self.ready().is_none() {
            // Opened once the facts are read: never on nothing.
            self.wants_form = true;
            return;
        }
        let facts = self.facts().cloned().unwrap_or_default();
        let fields = FormFields::new(&facts, &table, self.appearance, cx);
        window.focus(&fields.row.focus_handle(cx), cx);
        self.form = Some(fields);
        self.history = None;
        self.drafting = None;
        cx.notify();
    }

    /// Builds the facts from the form; keeps them, or marks what is wrong.
    pub(super) fn save(&mut self, cx: &mut Context<Self>) {
        let (Some(fields), Some(table)) = (&self.form, &self.table) else {
            return;
        };
        let built = fields.form(cx).build(table);
        match built {
            Ok(facts) => {
                let text = facts.to_yaml();
                if self.facts() == Some(&facts) || (facts.is_empty() && self.text().is_empty()) {
                    self.form = None;
                    cx.notify();
                    return;
                }
                self.write(text, "You edited the facts".to_owned(), false, cx);
            }
            Err(wrong) => {
                if let Some(fields) = &mut self.form {
                    fields.wrong = wrong;
                    fields.menu = None;
                }
                cx.notify();
            }
        }
    }

    fn add_filter(&mut self, cx: &mut Context<Self>) {
        let Some(mut fields) = self.form.take() else {
            return;
        };
        let mut subs = Vec::new();
        let keep = field("", "customer_id > 50", true, self.appearance, &mut subs, cx);
        let why = field(
            "",
            "internal test accounts",
            false,
            self.appearance,
            &mut subs,
            cx,
        );
        fields.leave_out.push((keep, why));
        fields.changes.extend(subs);
        self.form = Some(fields);
        cx.notify();
    }

    fn add_watch(&mut self, cx: &mut Context<Self>) {
        let Some(mut fields) = self.form.take() else {
            return;
        };
        let mut subs = Vec::new();
        let columns = field("", "columns", true, self.appearance, &mut subs, cx);
        let line = field(
            "",
            "What to watch out for, in a line",
            false,
            self.appearance,
            &mut subs,
            cx,
        );
        fields.watch.push(WatchFields {
            kind: WatchKind::Other,
            columns,
            line,
        });
        fields.changes.extend(subs);
        self.form = Some(fields);
        cx.notify();
    }

    fn add_join(&mut self, cx: &mut Context<Self>) {
        let Some(mut fields) = self.form.take() else {
            return;
        };
        let mut subs = Vec::new();
        let column = field("", "column", true, self.appearance, &mut subs, cx);
        let to = field(
            "",
            "schema.table.column",
            true,
            self.appearance,
            &mut subs,
            cx,
        );
        let note = field(
            "",
            "A note, if it needs one",
            false,
            self.appearance,
            &mut subs,
            cx,
        );
        fields.joins.push((column, to, note));
        fields.changes.extend(subs);
        self.form = Some(fields);
        cx.notify();
    }

    fn on_form(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut FormFields)) {
        if let Some(fields) = &mut self.form {
            change(fields);
            cx.notify();
        }
    }

    pub(super) fn form_card(
        &self,
        fields: &FormFields,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let wrong = fields.wrong.len();
        card(palette)
            .border_color(rgb(palette.focus))
            .child(
                section_head(palette)
                    .child(
                        div()
                            .semibold()
                            .child(format!("Editing {}", self.name.table)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .small()
                            .text_color(rgb(if wrong > 0 {
                                palette.danger
                            } else {
                                palette.muted
                            }))
                            .child(match wrong {
                                0 => format!(
                                    "Fields only. Each line is at most {LINE_CHARS} characters."
                                ),
                                1 => "One field needs a look: it's marked below.".to_owned(),
                                n => format!("{n} fields need a look: they're marked below."),
                            }),
                    )
                    .child(
                        Button::new("knowledge-cancel", "Cancel")
                            .kind(Kind::Quiet)
                            .small()
                            .keys("esc")
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| view.cancel(cx))),
                    )
                    .child(
                        Button::new("knowledge-save", "Save")
                            .kind(Kind::Primary)
                            .small()
                            .keys("⌘S")
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| view.save(cx))),
                    ),
            )
            .child(self.table_fields(fields, palette, cx))
            .child(Self::filter_fields(fields, palette, cx))
            .child(Self::column_fields(fields, palette, cx))
            .child(Self::watch_fields(fields, palette, cx))
            .child(Self::join_fields(fields, palette, cx))
            .child(
                div()
                    .px(px(S4))
                    .py(px(S2))
                    .border_t_1()
                    .border_color(rgb(palette.line))
                    .small()
                    .text_color(rgb(palette.muted))
                    .child("Saved as a new version; the old one stays in History."),
            )
    }

    fn table_fields(&self, fields: &FormFields, palette: &Palette, cx: &Context<Self>) -> Div {
        let deprecated = fields.deprecated;
        div()
            .px(px(S4))
            .py(px(S3))
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(labelled(
                "What a row is",
                &fields.row,
                fields.wrong(Slot::Row),
                true,
                palette,
                cx,
            ))
            .child(
                div()
                    .flex()
                    .gap(px(S3))
                    .items_start()
                    .child(div().w(px(220.)).child(labelled(
                        "One row per (columns)",
                        &fields.per,
                        fields.wrong(Slot::Per),
                        false,
                        palette,
                        cx,
                    )))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(label("Still used?", palette))
                            .child(
                                Button::new(
                                    "knowledge-deprecated",
                                    if deprecated {
                                        "No: kept for history"
                                    } else {
                                        "Yes"
                                    },
                                )
                                .small()
                                .render(palette)
                                .on_click(cx.listener(
                                    |view, _, _, cx| {
                                        view.on_form(cx, |f| f.deprecated = !f.deprecated);
                                    },
                                )),
                            ),
                    )
                    .when(deprecated, |d| {
                        d.child(div().flex_1().min_w_0().child(labelled(
                            "Use instead",
                            &fields.instead,
                            fields.wrong(Slot::Instead),
                            true,
                            palette,
                            cx,
                        )))
                    }),
            )
            .child(self.not_shown_note(palette))
    }

    /// The table's own key, so nobody types it into One row per.
    fn not_shown_note(&self, palette: &Palette) -> Div {
        let columns = self.table.as_ref().map_or(0, |t| t.columns.len());
        div().small().text_color(rgb(palette.muted)).child(format!(
            "{columns} columns below: describe only those whose names don't say it all."
        ))
    }

    fn filter_fields(fields: &FormFields, palette: &Palette, cx: &Context<Self>) -> Div {
        section(
            palette,
            "Leave out unless asked",
            "Rows any answer should skip: test data, soft deletes",
        )
        .children(
            fields
                .leave_out
                .iter()
                .enumerate()
                .map(|(at, (keep, why))| {
                    div()
                        .px(px(S4))
                        .py(px(S1))
                        .flex()
                        .items_start()
                        .gap(px(S2))
                        .child(div().w(px(240.)).child(input(
                            keep,
                            fields.wrong(Slot::Keep(at)),
                            palette,
                        )))
                        .child(div().flex_1().min_w_0().child(counted(
                            why,
                            fields.wrong(Slot::Why(at)),
                            palette,
                            cx,
                        )))
                        .child(remove(
                            ("knowledge-drop-filter", at),
                            palette,
                            cx,
                            move |f| {
                                if at < f.leave_out.len() {
                                    f.leave_out.remove(at);
                                }
                            },
                        ))
                }),
        )
        .child(add(
            "knowledge-add-filter",
            "Add a filter",
            palette,
            cx,
            Self::add_filter,
        ))
    }

    fn column_fields(fields: &FormFields, palette: &Palette, cx: &Context<Self>) -> Div {
        section(
            palette,
            "Columns",
            "Its meaning, unit, time zone and codes; empty where the name says it all",
        )
        .children(fields.columns.iter().enumerate().map(|(at, c)| {
            let money = c.unit.is_some_and(Unit::is_money);
            div()
                .px(px(S4))
                .py(px(S2))
                .border_t_1()
                .border_color(rgb(palette.line))
                .flex()
                .flex_col()
                .gap(px(S1))
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(S2))
                        .child(name_cell(&c.name, &c.type_name, palette))
                        .child(div().flex_1().min_w_0().child(counted(
                            &c.means,
                            fields.wrong(Slot::Means(at)),
                            palette,
                            cx,
                        )))
                        .child(Self::unit_picker(at, c.unit, fields, palette, cx))
                        .when(money, |d| {
                            d.child(div().w(px(64.)).flex_none().child(input(
                                &c.currency,
                                fields.wrong(Slot::Currency(at)),
                                palette,
                            )))
                        }),
                )
                .child(
                    div()
                        .pl(px(150. + S2))
                        .flex()
                        .items_start()
                        .gap(px(S2))
                        .children(c.time.as_ref().map(|(stored, reported)| {
                            div()
                                .flex()
                                .gap(px(S1))
                                .child(div().w(px(90.)).child(input(
                                    stored,
                                    fields.wrong(Slot::Time(at)),
                                    palette,
                                )))
                                .child(div().w(px(120.)).child(input(
                                    reported,
                                    fields.wrong(Slot::Reported(at)),
                                    palette,
                                )))
                        }))
                        .child(div().flex_1().min_w_0().child(input(
                            &c.codes,
                            fields.wrong(Slot::Codes(at)),
                            palette,
                        )))
                        .child(toggle(
                            ("knowledge-personal", at),
                            "Personal",
                            c.personal,
                            palette,
                            cx,
                            move |f| {
                                if let Some(c) = f.columns.get_mut(at) {
                                    c.personal = !c.personal;
                                }
                            },
                        ))
                        .child(toggle(
                            ("knowledge-avoid", at),
                            "Don't use",
                            c.avoid,
                            palette,
                            cx,
                            move |f| {
                                if let Some(c) = f.columns.get_mut(at) {
                                    c.avoid = !c.avoid;
                                }
                            },
                        )),
                )
        }))
    }

    fn unit_picker(
        at: usize,
        unit: Option<Unit>,
        fields: &FormFields,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let open = fields.menu == Some(Menu::Unit(at));
        div()
            .relative()
            .flex_none()
            .w(px(110.))
            .flex()
            .flex_col()
            .child(
                Button::new(("knowledge-unit", at), unit.map_or("No unit", Unit::key))
                    .small()
                    .render(palette)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.on_form(cx, |f| {
                            f.menu = if f.menu == Some(Menu::Unit(at)) {
                                None
                            } else {
                                Some(Menu::Unit(at))
                            };
                        });
                    })),
            )
            .children(fields.wrong(Slot::Unit(at)).map(|why| error(why, palette)))
            .when(open, |d| d.child(unit_menu(at, palette, cx)))
    }

    fn watch_fields(fields: &FormFields, palette: &Palette, cx: &Context<Self>) -> Div {
        section(
            palette,
            "Watch out for",
            "One line each, tied to the columns it is about",
        )
        .children(fields.watch.iter().enumerate().map(|(at, w)| {
            let open = fields.menu == Some(Menu::Kind(at));
            div()
                .px(px(S4))
                .py(px(S1))
                .flex()
                .items_start()
                .gap(px(S2))
                .child(
                    div()
                        .relative()
                        .w(px(140.))
                        .flex_none()
                        .child(
                            Button::new(("knowledge-kind", at), w.kind.words())
                                .small()
                                .render(palette)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.on_form(cx, |f| {
                                        f.menu = if f.menu == Some(Menu::Kind(at)) {
                                            None
                                        } else {
                                            Some(Menu::Kind(at))
                                        };
                                    });
                                })),
                        )
                        .when(open, |d| d.child(kind_menu(at, palette, cx))),
                )
                .child(div().w(px(150.)).flex_none().child(input(
                    &w.columns,
                    fields.wrong(Slot::WatchColumns(at)),
                    palette,
                )))
                .child(div().flex_1().min_w_0().child(counted(
                    &w.line,
                    fields.wrong(Slot::WatchLine(at)),
                    palette,
                    cx,
                )))
                .child(remove(
                    ("knowledge-drop-watch", at),
                    palette,
                    cx,
                    move |f| {
                        if at < f.watch.len() {
                            f.watch.remove(at);
                        }
                    },
                ))
        }))
        .child(add(
            "knowledge-add-watch",
            "Add a warning",
            palette,
            cx,
            Self::add_watch,
        ))
    }

    fn join_fields(fields: &FormFields, palette: &Palette, cx: &Context<Self>) -> Div {
        section(palette, "Joins", "Only those no foreign key declares")
            .children(
                fields
                    .joins
                    .iter()
                    .enumerate()
                    .map(|(at, (column, to, note))| {
                        div()
                            .px(px(S4))
                            .py(px(S1))
                            .flex()
                            .items_start()
                            .gap(px(S2))
                            .child(div().w(px(130.)).flex_none().child(input(
                                column,
                                fields.wrong(Slot::JoinColumn(at)),
                                palette,
                            )))
                            .child(div().pt(px(5.)).text_color(rgb(palette.muted)).child("="))
                            .child(div().w(px(220.)).flex_none().child(input(
                                to,
                                fields.wrong(Slot::JoinTo(at)),
                                palette,
                            )))
                            .child(div().flex_1().min_w_0().child(input(
                                note,
                                fields.wrong(Slot::JoinNote(at)),
                                palette,
                            )))
                            .child(remove(("knowledge-drop-join", at), palette, cx, move |f| {
                                if at < f.joins.len() {
                                    f.joins.remove(at);
                                }
                            }))
                    }),
            )
            .child(add(
                "knowledge-add-join",
                "Add a join",
                palette,
                cx,
                Self::add_join,
            ))
    }
}

fn section_head(palette: &Palette) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(S2))
        .px(px(S4))
        .py(px(S2))
        .border_b_1()
        .border_color(rgb(palette.line))
}

fn section(palette: &Palette, title: &'static str, hint: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .pb(px(S2))
        .border_t_1()
        .border_color(rgb(palette.line))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(S2))
                .px(px(S4))
                .pt(px(S3))
                .pb(px(S1))
                .child(div().semibold().child(title))
                .child(div().small().text_color(rgb(palette.muted)).child(hint)),
        )
}

fn label(text: &'static str, palette: &Palette) -> Div {
    div()
        .small()
        .medium()
        .text_color(rgb(palette.muted))
        .child(text)
}

fn error(why: &str, palette: &Palette) -> Div {
    div()
        .caption()
        .text_color(rgb(palette.danger))
        // The form's own copy of the message, to draw.
        .child(SharedString::from(why.to_owned()))
}

/// A field, and what is wrong with it under it.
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
        .children(wrong.map(|why| error(why, palette)))
}

/// A line field with its count of [`LINE_CHARS`], shown once it nears it.
fn counted(
    field: &Entity<TextField>,
    wrong: Option<&str>,
    palette: &Palette,
    cx: &gpui::App,
) -> Div {
    let used = field.read(cx).text().chars().count();
    input(field, wrong, palette).when(used > LINE_CHARS * 3 / 4 && wrong.is_none(), |d| {
        d.child(
            div()
                .caption()
                .tabular()
                .text_color(rgb(if used > LINE_CHARS {
                    palette.danger
                } else {
                    palette.muted
                }))
                .child(format!("{used} / {LINE_CHARS}")),
        )
    })
}

fn labelled(
    text: &'static str,
    field: &Entity<TextField>,
    wrong: Option<&str>,
    count: bool,
    palette: &Palette,
    cx: &Context<KnowledgeView>,
) -> Div {
    let used = field.read(cx).text().chars().count();
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .flex()
                .child(div().flex_1().child(label(text, palette)))
                .when(count && used > LINE_CHARS * 3 / 4, |d| {
                    d.child(
                        div()
                            .caption()
                            .tabular()
                            .text_color(rgb(if used > LINE_CHARS {
                                palette.danger
                            } else {
                                palette.muted
                            }))
                            .child(format!("{used} / {LINE_CHARS}")),
                    )
                }),
        )
        .child(input(field, wrong, palette))
}

fn toggle(
    id: (&'static str, usize),
    text: &'static str,
    on: bool,
    palette: &Palette,
    cx: &Context<KnowledgeView>,
    change: impl Fn(&mut FormFields) + 'static,
) -> impl IntoElement {
    Button::new(id, text)
        .kind(if on { Kind::Primary } else { Kind::Quiet })
        .small()
        .render(palette)
        .on_click(cx.listener(move |view, _, _, cx| view.on_form(cx, |f| change(f))))
}

fn remove(
    id: (&'static str, usize),
    palette: &Palette,
    cx: &Context<KnowledgeView>,
    change: impl Fn(&mut FormFields) + 'static,
) -> impl IntoElement {
    Button::new(id, "Remove")
        .kind(Kind::Quiet)
        .small()
        .render(palette)
        .on_click(cx.listener(move |view, _, _, cx| view.on_form(cx, |f| change(f))))
}

fn add(
    id: &'static str,
    text: &'static str,
    palette: &Palette,
    cx: &Context<KnowledgeView>,
    then: impl Fn(&mut KnowledgeView, &mut Context<KnowledgeView>) + 'static,
) -> Div {
    div().px(px(S4)).pt(px(S1)).child(
        Button::new(id, text)
            .kind(Kind::Quiet)
            .small()
            .render(palette)
            .on_click(cx.listener(move |view, _, _, cx| then(view, cx))),
    )
}

fn unit_menu(at: usize, palette: &Palette, cx: &Context<KnowledgeView>) -> impl IntoElement {
    let choices = std::iter::once(None).chain(Unit::ALL.into_iter().map(Some));
    div().absolute().top_full().left_0().child(deferred(
        anchored().child(
            menu_panel(palette)
                .id("knowledge-unit-menu")
                .occlude()
                .on_mouse_down_out(
                    cx.listener(|view, _, _, cx| view.on_form(cx, |f| f.menu = None)),
                )
                .children(choices.enumerate().map(|(row, unit)| {
                    menu_row(
                        ("knowledge-unit-pick", row),
                        unit.map_or("No unit", Unit::key),
                        None,
                        true,
                        palette,
                    )
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.on_form(cx, |f| {
                            if let Some(c) = f.columns.get_mut(at) {
                                c.unit = unit;
                            }
                            f.menu = None;
                        });
                    }))
                })),
        ),
    ))
}

fn kind_menu(at: usize, palette: &Palette, cx: &Context<KnowledgeView>) -> impl IntoElement {
    div().absolute().top_full().left_0().child(deferred(
        anchored().child(
            menu_panel(palette)
                .id("knowledge-kind-menu")
                .occlude()
                .on_mouse_down_out(
                    cx.listener(|view, _, _, cx| view.on_form(cx, |f| f.menu = None)),
                )
                .children(WatchKind::ALL.into_iter().enumerate().map(|(row, kind)| {
                    menu_row(
                        ("knowledge-kind-pick", row),
                        kind.words(),
                        None,
                        true,
                        palette,
                    )
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.on_form(cx, |f| {
                            if let Some(w) = f.watch.get_mut(at) {
                                w.kind = kind;
                            }
                            f.menu = None;
                        });
                    }))
                })),
        ),
    ))
}

/// A column's name, and its type or that it is gone.
fn name_cell(name: &str, type_name: &str, palette: &Palette) -> Div {
    let gone = type_name.is_empty();
    div()
        .w(px(150.))
        .flex_none()
        .flex()
        .flex_col()
        .child(div().mono().small().child(name.to_string()))
        .child(
            div()
                .mono()
                .caption()
                .text_color(rgb(if gone { palette.warning } else { palette.muted }))
                .child(if gone {
                    "gone from the table".to_owned()
                } else {
                    type_name.to_string()
                }),
        )
}
