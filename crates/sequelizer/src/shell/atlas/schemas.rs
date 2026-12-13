//! The Atlas's schemas: for each schema, what it holds, whether
//! its tables are left out of answers, and a few notes, one set for every
//! environment, sent with questions about its tables. Edited in place on a
//! small form; kept as the knowledge of the schema's name with no table.

use std::time::SystemTime;

use gpui::{
    Context, Div, Entity, ParentElement as _, SharedString, Styled as _, Subscription, Window, div,
    prelude::*, px, rgb,
};
use sequelizer_context::Name;
use sequelizer_context::facts::{LINE_CHARS, Line, SCHEMA_NOTES, SchemaFacts};
use sequelizer_store::{Scope, Write};

use super::data::Ready;
use super::known::Schema;
use super::{AtlasView, Read};
use crate::field::{FieldEvent, TextField};
use crate::local::Local;
use crate::shell::table::card;
use crate::theme::size::{CARD_ROW, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind, badge, segmented};

/// One schema's form while it is open.
pub(super) struct SchemaForm {
    schema: Box<str>,
    holds: Entity<TextField>,
    leave_out: bool,
    notes: Vec<Entity<TextField>>,
    /// Why it wasn't kept, if it wasn't.
    wrong: Option<SharedString>,
    _changes: Vec<Subscription>,
}

fn field(
    text: &str,
    hint: &'static str,
    appearance: Appearance,
    subs: &mut Vec<Subscription>,
    cx: &mut Context<AtlasView>,
) -> Entity<TextField> {
    let made = cx.new(|cx| {
        TextField::new(text, cx)
            .with_placeholder(hint)
            .with_appearance(appearance)
    });
    subs.push(cx.subscribe(&made, |_, _, event: &FieldEvent, cx| {
        if *event == FieldEvent::Changed {
            cx.notify();
        }
    }));
    made
}

impl SchemaForm {
    fn new(
        schema: &str,
        facts: &SchemaFacts,
        appearance: Appearance,
        cx: &mut Context<AtlasView>,
    ) -> Self {
        let mut subs = Vec::new();
        let holds = field(
            facts.holds.as_ref().map_or("", Line::as_str),
            "The shop's orders, payments and refunds",
            appearance,
            &mut subs,
            cx,
        );
        // Room for one more note than is kept, up to the most there may be.
        let notes = facts
            .notes
            .iter()
            .map(Line::as_str)
            .chain(std::iter::once(""))
            .take(SCHEMA_NOTES)
            .map(|note| {
                field(
                    note,
                    "Copied from production every night at 02:00",
                    appearance,
                    &mut subs,
                    cx,
                )
            })
            .collect();
        Self {
            schema: schema.into(),
            holds,
            leave_out: facts.leave_out,
            notes,
            wrong: None,
            _changes: subs,
        }
    }

    /// The facts typed, or why they can't be kept.
    fn facts(&self, cx: &gpui::App) -> Result<SchemaFacts, String> {
        let line = |field: &Entity<TextField>, what: &str| {
            let text = field.read(cx).text().trim();
            if text.is_empty() {
                return Ok(None);
            }
            Line::within(text, LINE_CHARS)
                .map(Some)
                .map_err(|why| format!("{what}: {why}"))
        };
        let holds = line(&self.holds, "What it holds")?;
        let notes = self
            .notes
            .iter()
            .map(|note| line(note, "A note"))
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .flatten()
            .collect();
        Ok(SchemaFacts {
            holds,
            leave_out: self.leave_out,
            notes,
        })
    }
}

impl AtlasView {
    /// Opens `schema`'s form, with what is known about it; asked for
    /// before the page is read, it opens once it is.
    pub(in crate::shell) fn edit_schema(
        &mut self,
        schema: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Read::Ready(ready) = &self.read else {
            self.wanted_schema = Some(schema.into());
            return;
        };
        let facts = ready
            .known
            .schemas
            .iter()
            .find(|s| *s.name == *schema)
            .and_then(|s| s.facts.clone())
            .unwrap_or_default();
        let form = SchemaForm::new(schema, &facts, self.appearance, cx);
        window.focus(&gpui::Focusable::focus_handle(form.holds.read(cx), cx), cx);
        self.schema_form = Some(form);
        cx.notify();
    }

    /// Areas & schemas, with `schema`'s form open.
    pub(in crate::shell) fn edit_schema_page(
        &mut self,
        schema: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show(super::Page::Areas, cx);
        self.edit_schema(schema, window, cx);
    }

    fn save_schema(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &mut self.schema_form else {
            return;
        };
        let facts = match form.facts(cx) {
            Ok(facts) => facts,
            Err(why) => {
                form.wrong = Some(why.into());
                cx.notify();
                return;
            }
        };
        let Some(local) = cx.try_global::<Local>() else {
            return;
        };
        // The store's job keeps its own copy of where.
        let key = self.place.key.clone();
        let name = Name::new(&form.schema, "");
        let what = format!("You edited schema {}'s facts", form.schema);
        let text = facts.to_yaml();
        let writing = local.ask(move |store| {
            store.write_knowledge(
                Scope {
                    connection: &key.0,
                    database: &key.1,
                },
                Some(&name),
                Write {
                    text: &text,
                    shape: None,
                    by_ai: false,
                    what: &what,
                    at: SystemTime::now(),
                },
            )
        });
        cx.spawn(async move |view, cx| {
            let wrote = writing.await;
            view.update(cx, |view, cx| {
                match wrote {
                    Some(Ok(_)) => {
                        view.schema_form = None;
                        view.changed(cx);
                    }
                    Some(Err(error)) => {
                        if let Some(form) = &mut view.schema_form {
                            form.wrong = Some(error.to_string().into());
                        }
                    }
                    None => {
                        if let Some(form) = &mut view.schema_form {
                            form.wrong = Some("Sequelizer's own file isn't open.".into());
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Every schema, what is known about it, and Edit.
    pub(super) fn schemas_card(&self, ready: &Ready, palette: &Palette, cx: &Context<Self>) -> Div {
        let schemas = &ready.known.schemas;
        let said = schemas.iter().filter(|s| s.facts.is_some()).count();
        let rows = schemas.iter().enumerate().map(|(at, schema)| {
            match self
                .schema_form
                .as_ref()
                .filter(|form| *form.schema == *schema.name)
            {
                Some(form) => Self::schema_editing(form, palette, cx).into_any_element(),
                None => Self::schema_row(at, schema, palette, cx).into_any_element(),
            }
        });
        let empty = schemas.is_empty().then(|| {
            div()
                .px(px(S4))
                .py(px(S4))
                .border_t_1()
                .border_color(rgb(palette.line))
                .text_color(rgb(palette.muted))
                .child("No schema read yet: open the database once and its schemas show here.")
        });
        card(palette)
            .child(
                div()
                    .h(px(CARD_ROW + 12.))
                    .px(px(S4))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().body().semibold().child("Schemas"))
                    .child(
                        div()
                            .caption()
                            .tabular()
                            .text_color(rgb(palette.muted))
                            .child(format!("{said} of {} described", schemas.len())),
                    ),
            )
            .children(rows)
            .children(empty)
    }

    fn schema_row(at: usize, schema: &Schema, palette: &Palette, cx: &Context<Self>) -> Div {
        let name = Box::clone(&schema.name);
        let (said, notes, left_out) = schema.facts.as_ref().map_or_else(
            || ("Nothing said about it yet".to_owned(), 0, false),
            |facts| {
                (
                    facts
                        .holds
                        .as_ref()
                        .map_or_else(|| "—".to_owned(), |h| h.as_str().to_owned()),
                    facts.notes.len(),
                    facts.leave_out,
                )
            },
        );
        div()
            .min_h(px(CARD_ROW + 8.))
            .px(px(S4))
            .py(px(S1))
            .flex()
            .items_center()
            .gap(px(S3))
            .border_t_1()
            .border_color(rgb(palette.line))
            .child(
                div()
                    .w(px(160.))
                    .flex_none()
                    .mono()
                    .truncate()
                    .child(schema.name.to_string()),
            )
            .child(
                div()
                    .w(px(80.))
                    .flex_none()
                    .small()
                    .tabular()
                    .text_color(rgb(palette.muted))
                    .child(crate::units::count(
                        u64::try_from(schema.tables).unwrap_or(0),
                        "table",
                        "tables",
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(schema.facts.is_none(), |d| d.text_color(rgb(palette.muted)))
                    .child(said),
            )
            .when(notes > 0, |d| {
                d.child(
                    div()
                        .small()
                        .text_color(rgb(palette.muted))
                        .child(crate::units::count(
                            u64::try_from(notes).unwrap_or(0),
                            "note",
                            "notes",
                        )),
                )
            })
            .when(left_out, |d| {
                d.child(badge("left out of answers", palette.amber))
            })
            .child(
                Button::new(("edit-schema", at), "Edit")
                    .kind(Kind::Quiet)
                    .small()
                    .render(palette)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.edit_schema(&name, window, cx);
                    })),
            )
    }

    fn schema_editing(form: &SchemaForm, palette: &Palette, cx: &Context<Self>) -> Div {
        let room = form.notes.len() < SCHEMA_NOTES;
        let line = |label: &'static str, value: Div| {
            div()
                .flex()
                .items_start()
                .gap(px(S3))
                .child(
                    div()
                        .w(px(140.))
                        .flex_none()
                        .pt(px(6.))
                        .text_color(rgb(palette.muted))
                        .child(label),
                )
                .child(div().flex_1().min_w_0().child(value))
        };
        div()
            .px(px(S4))
            .py(px(S3))
            .flex()
            .flex_col()
            .gap(px(S2))
            .border_t_1()
            .border_color(rgb(palette.line))
            .bg(rgb(palette.work))
            .child(div().mono().semibold().child(form.schema.to_string()))
            // An entity handle is a cheap reference.
            .child(line("What it holds", div().child(form.holds.clone())))
            .child(line(
                "In answers",
                div().flex().child(segmented(
                    palette,
                    "schema-leave-out",
                    [
                        (false, "Use its tables", None),
                        (true, "Leave them out", None),
                    ],
                    form.leave_out,
                    cx,
                    |view: &mut Self, leave_out, _, cx| {
                        if let Some(form) = &mut view.schema_form {
                            form.leave_out = leave_out;
                        }
                        cx.notify();
                    },
                )),
            ))
            .child(line(
                "Notes",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    // Entity handles are cheap references.
                    .children(form.notes.iter().cloned())
                    .when(room, |d| {
                        d.child(
                            div().child(
                                Button::new("schema-add-note", "Add a note")
                                    .kind(Kind::Quiet)
                                    .small()
                                    .render(palette)
                                    .on_click(cx.listener(|view, _, _, cx| view.add_note(cx))),
                            ),
                        )
                    }),
            ))
            .children(form.wrong.as_ref().map(|why| {
                div()
                    .small()
                    .text_color(rgb(palette.danger))
                    .child(why.clone())
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(div().flex_1().small().text_color(rgb(palette.muted)).child(
                        "Kept for every environment, and sent with questions about its tables.",
                    ))
                    .child(
                        Button::new("schema-cancel", "Cancel")
                            .small()
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.schema_form = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("schema-save", "Save")
                            .kind(Kind::Primary)
                            .small()
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| view.save_schema(cx))),
                    ),
            )
    }

    fn add_note(&mut self, cx: &mut Context<Self>) {
        let appearance = self.appearance;
        let Some(form) = &mut self.schema_form else {
            return;
        };
        if form.notes.len() >= SCHEMA_NOTES {
            return;
        }
        let made = cx.new(|cx| {
            TextField::new("", cx)
                .with_placeholder("Another thing to know about it")
                .with_appearance(appearance)
        });
        form.notes.push(made);
        cx.notify();
    }
}
