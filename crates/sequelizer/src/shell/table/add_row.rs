//! "+ Row": a new row's values typed into a form, one field a column. The
//! row waits with the other pending edits and is added when they are
//! committed. A field left empty takes the column's default, or NULL when
//! it has none; a column that may not be NULL and has no default must be
//! given a value.

use gpui::{
    AnyElement, Context, Entity, FocusHandle, Focusable as _, IntoElement, KeyDownEvent,
    ParentElement, Styled, Window, div, prelude::*, px, rgb, rgba,
};
use sequelizer_engine::ColumnDetail;

use super::TableView;
use crate::field::TextField;
use crate::theme::Palette;
use crate::theme::size::{RADIUS_LARGE, S1, S2, S3, S6};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, popover_shadow};

/// The form's state.
pub(in crate::shell) struct AddRow {
    /// Each column a value may be given for: its name, what an empty
    /// field means, and the field.
    fields: Vec<RowField>,
    focus: FocusHandle,
    /// Why the row can't be added as typed.
    problem: Option<String>,
}

struct RowField {
    name: Box<str>,
    type_name: Box<str>,
    empty: Empty,
    field: Entity<TextField>,
}

/// What an empty field means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Empty {
    /// The column's default (or the server's number for it).
    Default,
    Null,
    /// Nothing: a value is needed.
    Required,
}

impl Empty {
    fn of(column: &ColumnDetail) -> Self {
        match (&column.default, column.nullable) {
            (Some(_), _) => Self::Default,
            (None, true) => Self::Null,
            (None, false) => Self::Required,
        }
    }

    const fn placeholder(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Null => "NULL",
            Self::Required => "required",
        }
    }
}

/// The values to insert: those typed, by column; an empty field is left
/// out (its default) or NULL. Or the first column that needs a value.
/// A new row's values, by column; `None` is NULL.
type Values = Vec<(Box<str>, Option<Box<str>>)>;

fn row_values(typed: &[(&str, Empty, &str)]) -> Result<Values, String> {
    typed
        .iter()
        .filter_map(|&(name, empty, text)| match (text.is_empty(), empty) {
            (false, _) => Some(Ok((name.into(), Some(text.into())))),
            (true, Empty::Default) => None,
            (true, Empty::Null) => Some(Ok((name.into(), None))),
            (true, Empty::Required) => Some(Err(format!(
                "{name} needs a value: it may not be NULL and has no default."
            ))),
        })
        .collect()
}

impl TableView {
    /// "+ Row": the form, one field for each column the login may give a
    /// value to.
    pub(in crate::shell) fn open_add_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(table) = self.table() else {
            return;
        };
        let appearance = self.appearance;
        let columns: Vec<(Box<str>, Box<str>, Empty)> = table
            .details()
            .columns
            .iter()
            .filter(|c| c.readable && c.editable())
            // The form's own copies of the names and types it shows.
            .map(|c| (c.name.clone(), c.type_name.clone(), Empty::of(c)))
            .collect();
        let fields: Vec<RowField> = columns
            .into_iter()
            .map(|(name, type_name, empty)| RowField {
                field: cx.new(|cx| {
                    TextField::new("", cx)
                        .mono()
                        .with_placeholder(empty.placeholder())
                        .with_appearance(appearance)
                }),
                name,
                type_name,
                empty,
            })
            .collect();
        let focus = cx.focus_handle();
        match fields.first() {
            Some(first) => first.field.read(cx).focus_handle(cx).focus(window, cx),
            None => focus.focus(window, cx),
        }
        self.add_row = Some(AddRow {
            fields,
            focus,
            problem: None,
        });
        cx.notify();
    }

    fn close_add_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.add_row = None;
        self.grid.read(cx).focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// Add: the row joins the pending edits, or the form says what's
    /// missing.
    fn press_add_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.add_row.as_mut() else {
            return;
        };
        let texts: Vec<String> = form
            .fields
            .iter()
            .map(|f| f.field.read(cx).text().to_owned())
            .collect();
        let typed: Vec<(&str, Empty, &str)> = form
            .fields
            .iter()
            .zip(&texts)
            .map(|(f, text)| (&*f.name, f.empty, text.as_str()))
            .collect();
        match row_values(&typed) {
            Ok(values) => {
                self.grid.update(cx, |grid, cx| grid.add_row(values, cx));
                self.close_add_row(window, cx);
            }
            Err(problem) => {
                form.problem = Some(problem);
                cx.notify();
            }
        }
    }

    /// The form over the table.
    pub(super) fn add_row_view(
        &self,
        form: &AddRow,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let rows = form
            .fields
            .iter()
            .enumerate()
            .map(|(i, f)| field_row(i, f, palette));
        let card = div()
            .id("add-row")
            .track_focus(&form.focus)
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => view.close_add_row(window, cx),
                    "enter" if event.keystroke.modifiers.platform => {
                        view.press_add_row(window, cx);
                    }
                    _ => {}
                }
            }))
            .w(px(560.))
            .max_w_full()
            .max_h_full()
            .flex()
            .flex_col()
            .gap(px(S3))
            .p(px(S6))
            .rounded(px(RADIUS_LARGE))
            .bg(rgb(palette.work))
            .border_1()
            .border_color(rgb(palette.border))
            .shadow(popover_shadow(palette))
            .child(
                div()
                    .title()
                    .semibold()
                    .child(format!("New row in {}", self.name)),
            )
            .child(
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child("Empty fields take the column's default, or NULL. The row is added when the pending edits are committed."),
            )
            .child(
                div()
                    .id("add-row-fields")
                    .flex()
                    .flex_col()
                    .gap(px(S2))
                    .overflow_y_scroll()
                    .children(rows),
            )
            .children(form.problem.as_ref().map(|problem| {
                div()
                    .body()
                    .text_color(rgb(palette.danger))
                    .child(problem.clone())
            }))
            .child(
                div()
                    .pt(px(S1))
                    .flex()
                    .justify_end()
                    .gap(px(S2))
                    .child(
                        Button::new("add-row-cancel", "Cancel")
                            .kind(Kind::Secondary)
                            .keys("esc")
                            .render(palette)
                            .debug_selector(|| "add-row-cancel".to_owned())
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.close_add_row(window, cx);
                            })),
                    )
                    .child(
                        Button::new("add-row-add", "Add row")
                            .kind(Kind::Primary)
                            .keys("⌘↩")
                            .render(palette)
                            .debug_selector(|| "add-row-add".to_owned())
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.press_add_row(window, cx);
                            })),
                    ),
            );
        div()
            .id("add-row-scrim")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p(px(S6))
            .bg(rgba(palette.shadow))
            .occlude()
            .child(card)
            .into_any_element()
    }
}

/// One column's name and type, and its field.
fn field_row(i: usize, f: &RowField, palette: &Palette) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap(px(S3))
        .child(
            div()
                .w(px(180.))
                .flex_none()
                .flex()
                .flex_col()
                .child(div().mono().truncate().child(f.name.to_string()))
                .child(
                    div()
                        .caption()
                        .mono()
                        .truncate()
                        .text_color(rgb(palette.muted))
                        .child(f.type_name.to_string()),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .debug_selector(move || format!("add-row-{i}"))
                // Entity handles are cheap references.
                .child(f.field.clone()),
        )
}

#[cfg(test)]
mod tests {
    use super::{Empty, row_values};

    #[test]
    fn empty_fields_take_defaults_or_null_or_are_needed() {
        assert_eq!(
            row_values(&[
                ("id", Empty::Default, ""),
                ("status", Empty::Required, "new"),
                ("note", Empty::Null, ""),
                ("total", Empty::Default, "5"),
            ]),
            Ok(vec![
                ("status".into(), Some("new".into())),
                ("note".into(), None),
                ("total".into(), Some("5".into())),
            ])
        );
        assert_eq!(
            row_values(&[("status", Empty::Required, "")]),
            Err("status needs a value: it may not be NULL and has no default.".to_owned())
        );
    }
}
