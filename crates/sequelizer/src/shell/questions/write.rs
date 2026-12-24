//! Making a question in SQL: the editor, its answer under it, and beside
//! them the filters found in what is written.

use gpui::{
    AnyElement, Context, Entity, Focusable as _, IntoElement, ParentElement, Styled, Window, div,
    prelude::*, px, rgb,
};
use sequelizer_engine::chart::Look;
use sequelizer_engine::question::{Asks, Blank};

use super::page::{head, section, side_ground, trouble};
use super::sheet::{Sheet, value_said};
use super::{Mode, Open, Questions, Side, today};
use crate::assets::Icon;
use crate::editor::{EditorEvent, SqlEditor};
use crate::theme::Palette;
use crate::theme::size::{PAGE, RUN_BAR, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind};

/// The editor's height: enough for a query a person writes for a chart.
const EDITOR: f32 = 196.;

impl Questions {
    /// Starts one in SQL, with `sql` in the editor.
    pub(in crate::shell) fn write_new(
        &mut self,
        sql: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.choosing = None;
        let asks = Asks {
            sql: sql.into(),
            ..Asks::default()
        };
        self.open = Some(Box::new(Open::new(
            Sheet::new(asks, Look::default()),
            Mode::Asked,
        )));
        self.start_writing(window, cx);
    }

    /// The question open goes on in SQL.
    pub(super) fn start_writing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let source = self.source.clone(); // the catalog in it is shared
        let Some(open) = &mut self.open else {
            return;
        };
        let editor = cx.new(|cx| {
            let mut editor = SqlEditor::new(&open.sheet.asks.sql, cx);
            editor.set_source(source, cx);
            editor
        });
        let events = cx.subscribe(
            &editor,
            |view, editor, event: &EditorEvent, cx| match event {
                EditorEvent::Edited => view.written(&editor, cx),
                EditorEvent::Run(_) | EditorEvent::RunAll(_) => view.run(cx),
                EditorEvent::Explain(..) => {}
            },
        );
        editor.read(cx).focus_handle(cx).focus(window, cx);
        open.pop = None;
        open.mode = Mode::Writing {
            editor,
            _events: events,
        };
        cx.notify();
    }

    /// The SQL was changed by hand: its filters are found again, and it is
    /// no longer what was picked.
    fn written(&mut self, editor: &Entity<SqlEditor>, cx: &mut Context<Self>) {
        let path: Vec<&str> = self.source.search_path.iter().map(|s| &**s).collect();
        let Some(open) = &mut self.open else {
            return;
        };
        open.sheet.asks.sql = editor.read(cx).text().into();
        open.sheet.asks.built = None;
        open.sheet
            .read_blanks(self.source.dialect, &self.source.catalog, &path);
        if let Side::Blank(form) = &open.side
            && open.sheet.blank(form.name()).is_none()
        {
            open.side = Side::Facts;
        }
        cx.notify();
    }

    /// `SEQUELIZER_DEV_QUESTION`'s SQL, typed into the editor.
    pub(super) fn dev_type(&mut self, sql: &str, cx: &mut Context<Self>) {
        let Some(Mode::Writing { editor, .. }) = self.open.as_ref().map(|open| &open.mode) else {
            return;
        };
        let editor = editor.clone(); // a cheap handle
        editor.update(cx, |editor, cx| editor.replace_all(sql, cx));
        self.written(&editor, cx);
        self.run(cx);
    }

    /// Back to picking, for one whose SQL was only looked at.
    fn back_to_picking(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            open.mode = Mode::Building;
            open.side = Side::Facts;
        }
        cx.notify();
    }

    pub(super) fn write_page(
        &self,
        open: &Open,
        editor: &Entity<SqlEditor>,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let title = open
            .kept
            .as_ref()
            .map_or_else(|| "New question".to_owned(), |kept| kept.name.to_string());
        let said = "Write :name where something changes. It becomes a filter to fill in.";
        let blank = open.sheet.asks.sql.trim().is_empty();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                head(title, said.to_owned(), palette)
                    .when(open.sheet.asks.built.is_some(), |d| {
                        d.child(
                            Button::new("back-to-picking", "Back to picking")
                                .icon(Icon::ChevronLeft)
                                .render(palette)
                                .on_click(cx.listener(|view, _, _, cx| view.back_to_picking(cx))),
                        )
                    })
                    .children(Self::keep_or_cancel(open, palette, cx))
                    .border_b_1()
                    .border_color(rgb(palette.border)),
            )
            .children(trouble(open, palette))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            // An entity handle is a cheap reference.
                            .child(div().flex_none().h(px(EDITOR)).child(editor.clone()))
                            .child(
                                div()
                                    .flex_none()
                                    .h(px(RUN_BAR))
                                    .px(px(S3))
                                    .flex()
                                    .items_center()
                                    .border_t_1()
                                    .border_b_1()
                                    .border_color(rgb(palette.line))
                                    .child(
                                        Button::new("question-run", "Run")
                                            .kind(Kind::Primary)
                                            .icon(Icon::Play)
                                            .keys("\u{2318}\u{21b5}")
                                            .disabled(blank)
                                            .render(palette)
                                            .debug_selector(|| "question-run".to_owned())
                                            .on_click(cx.listener(|view, _, _, cx| view.run(cx))),
                                    ),
                            )
                            .child(
                                div()
                                    .id("written-answer")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .px(px(PAGE))
                                    .pt(px(S4))
                                    .child(self.answer(open, true, palette, cx)),
                            ),
                    )
                    .child(side_ground(palette).child(match &open.side {
                        Side::Blank(form) => Self::blank_panel(form, palette, cx),
                        Side::Look(form) => Self::look_panel(open, form, palette, cx),
                        Side::Facts => Self::found_panel(open, palette, cx),
                    })),
            )
            .into_any_element()
    }

    fn found_panel(open: &Open, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let blanks = &open.sheet.asks.blanks;
        section("Filters", palette)
            .border_b_0()
            .children(blanks.iter().map(|blank| {
                Self::blank_card(
                    blank,
                    format!("Starts at {}", starts(open, blank)),
                    palette,
                    cx,
                )
            }))
            .child(
                div()
                    .small()
                    .pt(px(S2))
                    .text_color(rgb(palette.muted))
                    .child(if blanks.is_empty() {
                        "None yet. A :name in the SQL shows here."
                    } else {
                        "Found in your SQL, with their kind read from the column."
                    }),
            )
            .into_any_element()
    }
}

/// What a filter starts at, as its card says it.
fn starts(open: &Open, blank: &Blank) -> String {
    let said = value_said(blank, &open.sheet.value(blank), today());
    match said.as_str() {
        "Any" => "any".to_owned(),
        "Needed" => "nothing: it needs a value".to_owned(),
        _ => said,
    }
}
