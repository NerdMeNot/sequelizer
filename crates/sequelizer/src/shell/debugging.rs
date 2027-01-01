//! Help › Copy Conversation for Debugging: the sheet that shows the
//! conversation as text (`assistant/report.rs`) before the person copies
//! it. Nothing is sent anywhere: it goes to the clipboard, when they press.

use gpui::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, Entity, EventEmitter, FocusHandle,
    Focusable, IntoElement, ParentElement, Render, SharedString, Styled, Subscription, Task,
    Window, div, prelude::*, px, rgb, uniform_list,
};

use super::Shell;
use super::assistant::Assistant;
use super::questions::Close;
use crate::theme::size::{RADIUS, RADIUS_LARGE, S2, S3, S4};
use crate::theme::ty::{LH_SMALL, Type as _};
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, popover_shadow, segmented};
use crate::units;

/// How wide the sheet is, and how tall its text.
const WIDTH: f32 = 720.;
const TALL: f32 = 340.;
/// The most of a line drawn: a request may be one long line, and laying
/// it all out takes as long as it is.
const LINE: usize = 240;

pub(super) struct Closed;

pub(super) struct DebugSheet {
    focus: FocusHandle,
    assistant: Entity<Assistant>,
    with_values: bool,
    /// This Mac's version of macOS, once it was read.
    system: Option<String>,
    text: String,
    /// The start of each line, as drawn.
    lines: Vec<SharedString>,
    _reading: Task<()>,
}

impl EventEmitter<Closed> for DebugSheet {}

impl Focusable for DebugSheet {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone() // a cheap handle
    }
}

impl DebugSheet {
    fn new(assistant: &Entity<Assistant>, cx: &mut Context<Self>) -> Self {
        let system = cx.background_spawn(async { crate::help::system() });
        let reading = cx.spawn(async move |sheet, cx| {
            let system = system.await;
            sheet
                .update(cx, |sheet: &mut Self, cx| {
                    sheet.system = system;
                    sheet.write(cx);
                })
                // It was closed meanwhile.
                .ok();
        });
        let mut sheet = Self {
            focus: cx.focus_handle(),
            assistant: Entity::clone(assistant),
            with_values: false,
            system: None,
            text: String::new(),
            lines: Vec::new(),
            _reading: reading,
        };
        sheet.write(cx);
        sheet
    }

    /// The text made anew, for what is to be in it.
    fn write(&mut self, cx: &mut Context<Self>) {
        let assistant = self.assistant.read(cx);
        self.text = assistant.report(self.with_values, self.system.as_deref());
        self.lines = self
            .text
            .lines()
            .map(|line| match line.char_indices().nth(LINE) {
                Some((at, _)) => format!("{}\u{2026}", line.get(..at).unwrap_or_default()).into(),
                None => line.to_owned().into(), // the element owns what it draws
            })
            .collect();
        cx.notify();
    }

    fn preview(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let list = uniform_list(
            "debug-lines",
            self.lines.len(),
            cx.processor(|sheet, range: std::ops::Range<usize>, _, cx| {
                let palette = theme::palette(cx);
                let lines = sheet.lines.get(range).unwrap_or_default().iter();
                lines
                    .map(|line| {
                        div()
                            .h(px(LH_SMALL))
                            .px(px(S3))
                            .small()
                            .mono()
                            .text_color(rgb(palette.work_text))
                            .whitespace_nowrap()
                            .child(SharedString::clone(line))
                    })
                    .collect::<Vec<_>>()
            }),
        );
        div()
            .h(px(TALL))
            .py(px(S2))
            .rounded(px(RADIUS))
            .border_1()
            .border_color(rgb(palette.line))
            .bg(rgb(palette.input))
            .overflow_hidden()
            .child(list.size_full())
            .into_any_element()
    }
}

impl Render for DebugSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let (said, ink) = if self.with_values {
            (
                "It now holds values from your database. Share it only with someone who may see them.",
                palette.warning,
            )
        } else {
            (
                "Values are taken out where they can be told apart. Names of tables and columns, and your questions, stay: read it first.",
                palette.muted,
            )
        };
        let size = u64::try_from(self.text.len()).unwrap_or(u64::MAX);
        div()
            .key_context("Questions")
            .track_focus(&self.focus)
            .debug_selector(|| "debug-sheet".to_owned())
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(Closed)))
            .w(px(WIDTH))
            .p(px(S4))
            .flex()
            .flex_col()
            .gap(px(S3))
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.work))
            .text_color(rgb(palette.work_text))
            .shadow(popover_shadow(palette))
            .child(div().title().child("Copy for debugging"))
            .child(div().small().text_color(rgb(palette.muted)).child(
                "What was asked, each step, the queries, and what the model was sent and said. \
                 No password, key, host or login. Nothing is sent anywhere: paste it where you need it.",
            ))
            .child(self.preview(palette, cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .child(segmented(
                        palette,
                        "debug-values",
                        [(false, "Without values", None), (true, "With values", None)],
                        self.with_values,
                        cx,
                        |sheet, with, _, cx| {
                            sheet.with_values = with;
                            sheet.write(cx);
                        },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .small()
                            .text_color(rgb(ink))
                            .child(said),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(
                        div()
                            .flex_1()
                            .caption()
                            .tabular()
                            .text_color(rgb(palette.muted))
                            .child(units::bytes(size)),
                    )
                    .child(
                        Button::new("debug-cancel", "Cancel")
                            .kind(Kind::Quiet)
                            .render(palette)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
                    )
                    .child(
                        Button::new("debug-copy", "Copy")
                            .kind(Kind::Primary)
                            .render(palette)
                            .debug_selector(|| "debug-copy".to_owned())
                            .on_click(cx.listener(|sheet, _, _, cx| {
                                let text = std::mem::take(&mut sheet.text);
                                cx.write_to_clipboard(ClipboardItem::new_string(text));
                                cx.emit(Closed);
                            })),
                    ),
            )
    }
}

impl Shell {
    /// Shows the conversation as text, to be copied.
    pub(super) fn copy_for_debugging(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let back = window.focused(cx);
        let sheet = cx.new(|cx| DebugSheet::new(&self.assistant, cx));
        sheet.focus_handle(cx).focus(window, cx);
        let closed = cx.subscribe_in(&sheet, window, move |shell, _, _: &Closed, window, cx| {
            shell.debugging = None;
            if let Some(back) = &back {
                back.focus(window, cx);
            }
            cx.notify();
        });
        self.debugging = Some((sheet, closed));
        cx.notify();
    }

    pub(super) fn debug_sheet(&self, palette: &Palette) -> Option<gpui::Div> {
        self.debugging.as_ref().map(|(sheet, _)| {
            div()
                .absolute()
                .inset_0()
                .pt(px(72.))
                .flex()
                .justify_center()
                .items_start()
                .bg(gpui::rgba(palette.shadow))
                .occlude()
                // An entity handle is a cheap reference.
                .child(sheet.clone())
        })
    }
}

/// The sheet while it is open.
pub(super) type Debugging = Option<(Entity<DebugSheet>, Subscription)>;
