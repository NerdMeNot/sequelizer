//! A text area on the editor's model (`sequelizer-editor`), for writing
//! a question or a longer text: it wraps at its width and grows with what
//! is written up to its most rows (`MOST_ROWS` unless set), then scrolls.
//! Enter submits, unless it is set to start new lines; shift-enter (or
//! option-enter) always starts a new line. It draws only its text: its owner
//! draws the box around it, with whatever buttons sit in it.

use std::ops::Range;

use gpui::{
    App, AvailableSpace, Bounds, ContentMask, Context, CursorStyle, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable,
    GlobalElementId, InspectorElementId, IntoElement, KeyBinding, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, Pixels, Point, Render, SharedString, Size, Style, TextRun,
    UTF16Selection, Window, WrappedLine, actions, div, fill, font, point, prelude::*, px, rgb,
    size,
};
use sequelizer_editor::{Editor, Motion, Settings};

use crate::field::{
    Backspace, Copy, Cut, Delete, DeleteToStart, DeleteWordLeft, End, FieldEvent, Left, Next,
    Paste, Previous, Redo, Right, SelectAll, SelectLeft, SelectRight, SelectToEnd, SelectToStart,
    SelectWordLeft, SelectWordRight, Start, Submit, Undo, WordLeft, WordRight,
};
use crate::theme::{Appearance, ty};

actions!(text_area, [Newline, Up, Down, SelectUp, SelectDown]);

const CONTEXT: &str = "TextArea";
/// The rows it shows when empty, so it reads as room to write.
const LEAST_ROWS: f32 = 2.;
/// The most rows it grows to before it scrolls.
const MOST_ROWS: f32 = 8.;

pub fn bind_keys(cx: &mut App) {
    let c = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new("alt-backspace", DeleteWordLeft, c),
        KeyBinding::new("cmd-backspace", DeleteToStart, c),
        KeyBinding::new("left", Left, c),
        KeyBinding::new("right", Right, c),
        KeyBinding::new("alt-left", WordLeft, c),
        KeyBinding::new("alt-right", WordRight, c),
        KeyBinding::new("up", Up, c),
        KeyBinding::new("down", Down, c),
        KeyBinding::new("shift-up", SelectUp, c),
        KeyBinding::new("shift-down", SelectDown, c),
        KeyBinding::new("cmd-up", Start, c),
        KeyBinding::new("cmd-down", End, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("alt-shift-left", SelectWordLeft, c),
        KeyBinding::new("alt-shift-right", SelectWordRight, c),
        KeyBinding::new("cmd-shift-up", SelectToStart, c),
        KeyBinding::new("cmd-shift-down", SelectToEnd, c),
        KeyBinding::new("cmd-a", SelectAll, c),
        KeyBinding::new("cmd-z", Undo, c),
        KeyBinding::new("cmd-shift-z", Redo, c),
        KeyBinding::new("cmd-c", Copy, c),
        KeyBinding::new("cmd-x", Cut, c),
        KeyBinding::new("cmd-v", Paste, c),
        KeyBinding::new("enter", Submit, c),
        KeyBinding::new("shift-enter", Newline, c),
        KeyBinding::new("alt-enter", Newline, c),
        KeyBinding::new("tab", Next, c),
        KeyBinding::new("shift-tab", Previous, c),
    ]);
}

pub struct TextArea {
    editor: Editor,
    focus: FocusHandle,
    placeholder: SharedString,
    appearance: Appearance,
    /// How far the text is scrolled up to keep the cursor in view.
    scroll: Pixels,
    layout: Option<AreaLayout>,
    selecting: bool,
    /// The fewest and most rows it is drawn with.
    rows: (f32, f32),
    /// Enter starts a new line (see [`TextArea::with_enter_newline`]).
    enter_newline: bool,
}

/// Where the text was drawn last frame, for the mouse, the arrows and the
/// input method.
struct AreaLayout {
    /// The text's top left, before scrolling.
    origin: Point<Pixels>,
    lines: Vec<Shaped>,
}

/// One line of the text (up to a line break), wrapped: where it starts in
/// the text and how far down it is drawn.
struct Shaped {
    start: usize,
    top: Pixels,
    line: WrappedLine,
}

impl std::fmt::Debug for TextArea {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextArea")
            .field("len", &self.editor.text().len())
            .finish_non_exhaustive()
    }
}

impl EventEmitter<FieldEvent> for TextArea {}

impl Focusable for TextArea {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

fn line_height() -> Pixels {
    px(ty::LH)
}

impl TextArea {
    pub fn new(text: &str, cx: &Context<Self>) -> Self {
        let settings = Settings {
            auto_pairs: false,
            ..Settings::default()
        };
        let mut editor = Editor::new(text).with_settings(settings);
        editor.move_cursors(Motion::DocEnd, false);
        Self {
            editor,
            focus: cx.focus_handle().tab_stop(true),
            placeholder: SharedString::default(),
            appearance: Appearance::default(),
            scroll: px(0.),
            layout: None,
            selecting: false,
            rows: (LEAST_ROWS, MOST_ROWS),
            enter_newline: false,
        }
    }

    /// Shows at least `least` rows and grows to `most` before scrolling.
    #[must_use]
    pub fn with_rows(self, least: f32, most: f32) -> Self {
        Self {
            rows: (least, most),
            ..self
        }
    }

    /// Enter starts a new line rather than submitting: for writing a text,
    /// not asking.
    #[must_use]
    pub fn with_enter_newline(self) -> Self {
        Self {
            enter_newline: true,
            ..self
        }
    }

    pub fn with_placeholder(self, placeholder: impl Into<SharedString>) -> Self {
        Self {
            placeholder: placeholder.into(),
            ..self
        }
    }

    #[must_use]
    pub fn with_appearance(self, appearance: Appearance) -> Self {
        Self { appearance, ..self }
    }

    pub fn text(&self) -> &str {
        self.editor.text()
    }

    /// Replaces the text, as one undoable edit, and says so.
    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.editor.text() == text {
            return;
        }
        self.act(cx, |editor| {
            editor.select_all();
            editor.type_text(text);
        });
    }

    pub fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        cx.notify();
    }

    fn act(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Editor)) {
        f(&mut self.editor);
        if !self.editor.take_changes().is_empty() {
            cx.emit(FieldEvent::Changed);
        }
        cx.notify();
    }

    fn moved(&mut self, motion: Motion, select: bool, cx: &mut Context<Self>) {
        self.act(cx, |editor| {
            let newest = editor.newest();
            if !select && !newest.is_empty() && matches!(motion, Motion::Left | Motion::Right) {
                let to = if motion == Motion::Left {
                    newest.start()
                } else {
                    newest.end()
                };
                editor.click(to);
                return;
            }
            editor.move_cursors(motion, select);
        });
    }

    /// Up or down a drawn row, keeping as near the same x as the row has;
    /// past the first or last row, to the text's start or end.
    fn vertical(&mut self, rows: f32, select: bool, cx: &mut Context<Self>) {
        let head = self.editor.newest().head;
        let to = self.layout.as_ref().and_then(|layout| {
            let at = position_in(&layout.lines, head)?;
            let y = at.y + line_height() * rows + line_height() / 2.;
            if y < px(0.) {
                return Some(0);
            }
            let bottom = layout.lines.last().map_or(px(0.), |last| {
                last.top + last.line.size(line_height()).height
            });
            if y >= bottom {
                return Some(self.editor.text().len());
            }
            Some(index_in(
                &layout.lines,
                point(at.x, y),
                self.editor.text().len(),
            ))
        });
        let Some(to) = to else {
            let motion = if rows < 0. { Motion::Up } else { Motion::Down };
            self.moved(motion, select, cx);
            return;
        };
        self.act(cx, |editor| {
            if select {
                editor.extend_to(to);
            } else {
                editor.click(to);
            }
        });
    }

    fn offset_at(&self, position: Point<Pixels>) -> usize {
        let len = self.editor.text().len();
        self.layout.as_ref().map_or(len, |layout| {
            let inside = point(
                position.x - layout.origin.x,
                position.y - layout.origin.y + self.scroll,
            );
            index_in(&layout.lines, inside, len)
        })
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let offset = self.offset_at(event.position);
        self.selecting = true;
        self.act(cx, |editor| match event.click_count {
            1 if event.modifiers.shift => editor.extend_to(offset),
            1 => editor.click(offset),
            2 => editor.select_word_at(offset),
            _ => editor.select_all(),
        });
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.selecting && event.pressed_button == Some(MouseButton::Left) {
            let offset = self.offset_at(event.position);
            self.act(cx, |editor| editor.extend_to(offset));
        }
    }

    fn register(div: gpui::Div, cx: &Context<Self>) -> gpui::Div {
        div.on_action(cx.listener(|v, _: &Backspace, _, cx| v.act(cx, Editor::backspace)))
            .on_action(cx.listener(|v, _: &Delete, _, cx| v.act(cx, Editor::delete)))
            .on_action(cx.listener(|v, _: &DeleteWordLeft, _, cx| {
                v.act(cx, Editor::delete_word_left);
            }))
            .on_action(cx.listener(|v, _: &DeleteToStart, _, cx| {
                v.act(cx, Editor::delete_to_line_start);
            }))
            .on_action(cx.listener(|v, _: &Left, _, cx| v.moved(Motion::Left, false, cx)))
            .on_action(cx.listener(|v, _: &Right, _, cx| v.moved(Motion::Right, false, cx)))
            .on_action(cx.listener(|v, _: &WordLeft, _, cx| v.moved(Motion::WordLeft, false, cx)))
            .on_action(cx.listener(|v, _: &WordRight, _, cx| v.moved(Motion::WordRight, false, cx)))
            .on_action(cx.listener(|v, _: &Up, _, cx| v.vertical(-1., false, cx)))
            .on_action(cx.listener(|v, _: &Down, _, cx| v.vertical(1., false, cx)))
            .on_action(cx.listener(|v, _: &SelectUp, _, cx| v.vertical(-1., true, cx)))
            .on_action(cx.listener(|v, _: &SelectDown, _, cx| v.vertical(1., true, cx)))
            .on_action(cx.listener(|v, _: &Start, _, cx| v.moved(Motion::DocStart, false, cx)))
            .on_action(cx.listener(|v, _: &End, _, cx| v.moved(Motion::DocEnd, false, cx)))
            .on_action(cx.listener(|v, _: &SelectLeft, _, cx| v.moved(Motion::Left, true, cx)))
            .on_action(cx.listener(|v, _: &SelectRight, _, cx| v.moved(Motion::Right, true, cx)))
            .on_action(cx.listener(|v, _: &SelectWordLeft, _, cx| {
                v.moved(Motion::WordLeft, true, cx);
            }))
            .on_action(cx.listener(|v, _: &SelectWordRight, _, cx| {
                v.moved(Motion::WordRight, true, cx);
            }))
            .on_action(
                cx.listener(|v, _: &SelectToStart, _, cx| v.moved(Motion::DocStart, true, cx)),
            )
            .on_action(cx.listener(|v, _: &SelectToEnd, _, cx| v.moved(Motion::DocEnd, true, cx)))
            .on_action(cx.listener(|v, _: &SelectAll, _, cx| v.act(cx, Editor::select_all)))
            .on_action(cx.listener(|v, _: &Undo, _, cx| {
                v.act(cx, |e| {
                    e.undo();
                });
            }))
            .on_action(cx.listener(|v, _: &Redo, _, cx| {
                v.act(cx, |e| {
                    e.redo();
                });
            }))
            .on_action(cx.listener(|v, _: &Copy, _, cx| {
                let (text, _) = v.editor.copy();
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            }))
            .on_action(cx.listener(|v, _: &Cut, _, cx| {
                let mut cut = String::new();
                v.act(cx, |e| cut = e.cut().0);
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(cut));
            }))
            .on_action(cx.listener(|v, _: &Paste, _, cx| {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    v.act(cx, |e| e.paste(&text, false));
                }
            }))
            .on_action(cx.listener(|v, _: &Newline, _, cx| v.act(cx, |e| e.type_text("\n"))))
            .on_action(cx.listener(|v, _: &Submit, _, cx| {
                if v.enter_newline {
                    v.act(cx, |e| e.type_text("\n"));
                } else {
                    cx.emit(FieldEvent::Submit);
                }
            }))
            .on_action(cx.listener(|_, _: &Next, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &Previous, window, cx| window.focus_prev(cx)))
    }
}

impl Render for TextArea {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        let root = div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .w_full()
            .flex()
            .cursor(CursorStyle::IBeam)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|v, _, _, _| v.selecting = false),
            );
        Self::register(root, cx).child(AreaElement {
            view: cx.entity(),
            focused,
        })
    }
}

/// The text's lines, wrapped at `width`: the placeholder's when it is
/// empty. Shaping fails only when the font can't be read; nothing is then
/// drawn, and the next frame tries again.
fn shape(view: &TextArea, width: Pixels, window: &Window) -> Vec<Shaped> {
    let palette = view.appearance.palette();
    let empty = view.editor.text().is_empty();
    let (text, color) = if empty {
        (view.placeholder.clone(), palette.muted)
    } else {
        // Shaping needs its own copy of the text.
        (
            SharedString::from(view.editor.text().to_owned()),
            palette.work_text,
        )
    };
    let run = TextRun {
        len: text.len(),
        font: font(ty::UI),
        color: rgb(color).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let starts = if empty {
        vec![0]
    } else {
        line_starts(view.editor.text())
    };
    let shaped = window
        .text_system()
        .shape_text(text, px(ty::BODY), &[run], Some(width), None)
        .unwrap_or_default();
    let mut top = px(0.);
    shaped
        .into_iter()
        .zip(starts)
        .map(|(line, start)| {
            let at = top;
            top += line.size(line_height()).height;
            Shaped {
                start,
                top: at,
                line,
            }
        })
        .collect()
}

/// Where each line starts: 0, and after each line break.
fn line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(at, _)| at + 1))
        .collect()
}

/// The height of `lines`, at least one row.
fn height_of(lines: &[Shaped]) -> Pixels {
    lines
        .last()
        .map_or_else(line_height, |last| {
            last.top + last.line.size(line_height()).height
        })
        .max(line_height())
}

/// Where `offset` is drawn, from the text's top left.
fn position_in(lines: &[Shaped], offset: usize) -> Option<Point<Pixels>> {
    let shaped = lines.iter().rev().find(|shaped| shaped.start <= offset)?;
    let at = shaped
        .line
        .position_for_index(offset - shaped.start, line_height())?;
    Some(point(at.x, at.y + shaped.top))
}

/// The offset nearest `position`, from the text's top left.
fn index_in(lines: &[Shaped], position: Point<Pixels>, len: usize) -> usize {
    let Some(shaped) = lines
        .iter()
        .rev()
        .find(|shaped| shaped.top <= position.y)
        .or_else(|| lines.first())
    else {
        return len;
    };
    let inside = point(
        position.x.max(px(0.)),
        (position.y - shaped.top).max(px(0.)),
    );
    let at = shaped
        .line
        .closest_index_for_position(inside, line_height())
        .unwrap_or_else(|at| at);
    (shaped.start + at).min(len)
}

/// How far to scroll so the row at `cursor_y` is in a view `shown` high
/// over text `total` high.
fn scrolled(current: Pixels, cursor_y: Pixels, shown: Pixels, total: Pixels) -> Pixels {
    let wanted = if cursor_y < current {
        cursor_y
    } else if cursor_y + line_height() > current + shown {
        cursor_y + line_height() - shown
    } else {
        current
    };
    wanted.min((total - shown).max(px(0.))).max(px(0.))
}

struct AreaElement {
    view: Entity<TextArea>,
    focused: bool,
}

struct AreaFrame {
    lines: Vec<Shaped>,
    origin: Point<Pixels>,
    selection: Vec<Bounds<Pixels>>,
    cursor: Option<Bounds<Pixels>>,
    selection_color: u32,
    cursor_color: u32,
}

impl Element for AreaElement {
    type RequestLayoutState = ();
    type PrepaintState = AreaFrame;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        _: &mut App,
    ) -> (LayoutId, ()) {
        let view = Entity::clone(&self.view);
        let style = Style {
            flex_grow: 1.,
            min_size: Size {
                width: px(0.).into(),
                ..Style::default().min_size
            },
            ..Style::default()
        };
        let layout = window.request_measured_layout(style, move |known, available, window, cx| {
            let width = known.width.unwrap_or(match available.width {
                AvailableSpace::Definite(width) => width,
                AvailableSpace::MinContent | AvailableSpace::MaxContent => px(0.),
            });
            let area = view.read(cx);
            let (least, most) = area.rows;
            let lines = shape(area, width, window);
            let height = height_of(&lines)
                .max(line_height() * least)
                .min(line_height() * most);
            size(width, height)
        });
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> AreaFrame {
        let view = self.view.read(cx);
        let palette = view.appearance.palette();
        let lines = shape(view, bounds.size.width, window);
        let empty = view.editor.text().is_empty();
        let newest = view.editor.newest();
        let at = |offset: usize| {
            if empty {
                Some(point(px(0.), px(0.)))
            } else {
                position_in(&lines, offset)
            }
        };
        let cursor_at = at(newest.head).unwrap_or_default();
        let scroll = scrolled(
            view.scroll,
            cursor_at.y,
            bounds.size.height,
            height_of(&lines),
        );
        let origin = point(bounds.origin.x, bounds.origin.y - scroll);
        let selection = match (newest.is_empty(), at(newest.start()), at(newest.end())) {
            (false, Some(from), Some(to)) => selection_rows(from, to, bounds.size.width)
                .into_iter()
                .map(|row| Bounds::new(origin + row.origin, row.size))
                .collect(),
            _ => Vec::new(),
        };
        let cursor = (self.focused && newest.is_empty())
            .then(|| Bounds::new(origin + cursor_at, size(px(1.5), line_height())));
        let frame = AreaFrame {
            lines: Vec::new(),
            origin,
            selection,
            cursor,
            selection_color: palette.code.selection,
            cursor_color: palette.code.cursor,
        };
        self.view.update(cx, |view, _| {
            view.scroll = scroll;
            view.layout = Some(AreaLayout {
                origin: bounds.origin,
                lines,
            });
        });
        // The lines are drawn from the layout kept on the view.
        frame
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        frame: &mut AreaFrame,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.view.read(cx).focus.clone();
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, Entity::clone(&self.view)),
            cx,
        );
        // Moved out for the paint, so the view isn't borrowed while the
        // window is; put back after.
        let lines = self
            .view
            .update(cx, |view, _| {
                view.layout
                    .as_mut()
                    .map(|layout| std::mem::take(&mut layout.lines))
            })
            .unwrap_or_default();
        frame.lines = lines;
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for row in &frame.selection {
                window.paint_quad(fill(*row, rgb(frame.selection_color)));
            }
            for shaped in &frame.lines {
                // Painting only fails when glyphs cannot be rasterised; the
                // next frame retries.
                shaped
                    .line
                    .paint(
                        point(frame.origin.x, frame.origin.y + shaped.top),
                        line_height(),
                        gpui::TextAlign::Left,
                        None,
                        window,
                        cx,
                    )
                    .ok();
            }
            if let Some(cursor) = frame.cursor {
                window.paint_quad(fill(cursor, rgb(frame.cursor_color)));
            }
        });
        let lines = std::mem::take(&mut frame.lines);
        self.view.update(cx, |view, _| {
            if let Some(layout) = view.layout.as_mut() {
                layout.lines = lines;
            }
        });
    }
}

/// The rows a selection from `from` to `to` covers, from the text's top
/// left: the first from `from` to the edge, whole rows between, the last
/// up to `to`.
fn selection_rows(from: Point<Pixels>, to: Point<Pixels>, width: Pixels) -> Vec<Bounds<Pixels>> {
    let row = line_height();
    if from.y == to.y {
        return vec![Bounds::new(from, size(to.x - from.x, row))];
    }
    let mut rows = vec![Bounds::new(from, size(width - from.x, row))];
    let mut y = from.y + row;
    while y < to.y {
        rows.push(Bounds::new(point(px(0.), y), size(width, row)));
        y += row;
    }
    rows.push(Bounds::new(point(px(0.), to.y), size(to.x, row)));
    rows
}

impl EntityInputHandler for TextArea {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let buffer = self.editor.buffer();
        let range = buffer.from_utf16(range_utf16.start)..buffer.from_utf16(range_utf16.end);
        actual_range.replace(buffer.to_utf16(range.start)..buffer.to_utf16(range.end));
        // The platform asks for an owned copy.
        Some(buffer.slice(range).to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let newest = self.editor.newest();
        let buffer = self.editor.buffer();
        Some(UTF16Selection {
            range: buffer.to_utf16(newest.start())..buffer.to_utf16(newest.end()),
            reversed: newest.is_reversed(),
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let buffer = self.editor.buffer();
        self.editor
            .marked_range()
            .map(|r| buffer.to_utf16(r.start)..buffer.to_utf16(r.end))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.editor.unmark();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.act(cx, |e| e.replace_text_in_range(range_utf16, text));
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        selected_utf16: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.act(cx, |e| {
            e.replace_and_mark(range_utf16, text, selected_utf16);
        });
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.layout.as_ref()?;
        let offset = self.editor.buffer().from_utf16(range_utf16.start);
        let at = position_in(&layout.lines, offset)?;
        Some(Bounds::new(
            point(layout.origin.x + at.x, layout.origin.y + at.y - self.scroll),
            size(px(1.), line_height()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let offset = self.offset_at(point);
        Some(self.editor.buffer().to_utf16(offset))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext as _, Focusable as _, TestAppContext, point, px};

    use super::{TextArea, line_height, line_starts, scrolled, selection_rows};
    use crate::field::FieldEvent;

    #[gpui::test]
    fn typing_new_lines_moving_between_them_and_submitting(cx: &mut TestAppContext) {
        cx.update(super::bind_keys);
        let (area, cx) = cx.add_window_view(|_, cx| TextArea::new("", cx));
        cx.update(|window, cx| {
            let focus = area.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        let submitted = cx.update(|_, cx| cx.new(|_| 0_usize));
        cx.update(|_, cx| {
            let counting = gpui::Entity::clone(&submitted);
            cx.subscribe(&area, move |_, event: &FieldEvent, cx| {
                if *event == FieldEvent::Submit {
                    counting.update(cx, |count, _| *count += 1);
                }
            })
            .detach();
        });
        cx.simulate_keystrokes("a b shift-enter c d alt-enter e");
        cx.run_until_parked();
        assert_eq!(area.read_with(cx, |a, _| a.text().to_owned()), "ab\ncd\ne");
        // Up from after "e" keeps its x: after the "c" above it.
        cx.simulate_keystrokes("up x");
        cx.run_until_parked();
        assert_eq!(area.read_with(cx, |a, _| a.text().to_owned()), "ab\ncxd\ne");
        cx.simulate_keystrokes("up up y down down z");
        cx.run_until_parked();
        assert_eq!(
            area.read_with(cx, |a, _| a.text().to_owned()),
            "yab\ncxd\nez",
            "past the first row is the start; past the last, the end"
        );
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(submitted.read_with(cx, |count, _| *count), 1);
        assert_eq!(
            area.read_with(cx, |a, _| a.text().to_owned()),
            "yab\ncxd\nez",
            "enter submits, it adds no line"
        );
    }

    #[test]
    fn lines_start_after_each_break() {
        assert_eq!(line_starts(""), [0]);
        assert_eq!(line_starts("one"), [0]);
        assert_eq!(line_starts("one\ntwo\n"), [0, 4, 8]);
    }

    #[test]
    fn the_cursor_row_stays_in_view() {
        let row = line_height();
        // All of it fits: no scroll.
        assert_eq!(scrolled(px(0.), row * 2., row * 3., row * 3.), px(0.));
        // The cursor on row 10 of 12, eight shown: scrolled so row 10 is the last shown.
        assert_eq!(scrolled(px(0.), row * 10., row * 8., row * 12.), row * 3.);
        // Back to the top.
        assert_eq!(scrolled(row * 3., px(0.), row * 8., row * 12.), px(0.));
    }

    #[test]
    fn a_selection_over_rows_covers_each() {
        let row = line_height();
        let one = selection_rows(point(px(10.), px(0.)), point(px(40.), px(0.)), px(200.));
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].size.width, px(30.));
        let three = selection_rows(point(px(10.), px(0.)), point(px(40.), row * 2.), px(200.));
        assert_eq!(three.len(), 3);
        assert_eq!(three[0].size.width, px(190.));
        assert_eq!(three[1].size.width, px(200.));
        assert_eq!(three[2].size.width, px(40.));
    }
}
