//! A one-line text field on the editor's model (`sequelizer-editor`), so
//! it gets the same word motions, undo and input-method handling as the
//! SQL editor. A secret field shows one dot per character and never puts
//! its text on the clipboard.

use std::ops::Range;

use gpui::{
    App, Bounds, BoxShadow, ContentMask, Context, CursorStyle, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable,
    GlobalElementId, InspectorElementId, IntoElement, KeyBinding, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, Pixels, Point, Render, ShapedLine, SharedString, Style,
    TextRun, UTF16Selection, Window, actions, div, fill, font, point, prelude::*, px, rgb, rgba,
    size,
};
use sequelizer_editor::{Editor, Motion, Settings};

use crate::assets::Icon;
use crate::theme::size::{CONTROL, RADIUS, S2};
use crate::theme::{self, ty};
use crate::ui::icon;

actions!(
    text_field,
    [
        Backspace,
        Delete,
        DeleteWordLeft,
        DeleteToStart,
        Left,
        Right,
        WordLeft,
        WordRight,
        Start,
        End,
        SelectLeft,
        SelectRight,
        SelectWordLeft,
        SelectWordRight,
        SelectToStart,
        SelectToEnd,
        SelectAll,
        Undo,
        Redo,
        Copy,
        Cut,
        Paste,
        Submit,
        Next,
        Previous,
    ]
);

const CONTEXT: &str = "TextField";
pub const HEIGHT: f32 = CONTROL;
/// A field's icon, beside text of the body size.
const ICON_FIELD: f32 = 14.;
const PAD: f32 = 8.0;
/// A secret's stand-in for each character.
const DOT: char = '•';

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
        KeyBinding::new("cmd-left", Start, c),
        KeyBinding::new("home", Start, c),
        KeyBinding::new("up", Start, c),
        KeyBinding::new("cmd-right", End, c),
        KeyBinding::new("end", End, c),
        KeyBinding::new("down", End, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("alt-shift-left", SelectWordLeft, c),
        KeyBinding::new("alt-shift-right", SelectWordRight, c),
        KeyBinding::new("cmd-shift-left", SelectToStart, c),
        KeyBinding::new("cmd-shift-right", SelectToEnd, c),
        KeyBinding::new("cmd-a", SelectAll, c),
        KeyBinding::new("cmd-z", Undo, c),
        KeyBinding::new("cmd-shift-z", Redo, c),
        KeyBinding::new("cmd-c", Copy, c),
        KeyBinding::new("cmd-x", Cut, c),
        KeyBinding::new("cmd-v", Paste, c),
        KeyBinding::new("enter", Submit, c),
        KeyBinding::new("tab", Next, c),
        KeyBinding::new("shift-tab", Previous, c),
    ]);
}

/// What a field tells its owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldEvent {
    /// The text changed.
    Changed,
    /// Enter was pressed.
    Submit,
}

/// Who draws the box around the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Frame {
    Own,
    /// The view it sits in, which shows the focus too.
    Outer,
}

pub struct TextField {
    frame: Frame,
    editor: Editor,
    focus: FocusHandle,
    secret: bool,
    /// Typed in the code face: URLs and other text a machine reads.
    mono: bool,
    /// Before the text: what the field is for (a magnifying glass).
    icon: Option<Icon>,
    placeholder: SharedString,
    /// How far the text is scrolled left to keep the cursor in view.
    scroll: Pixels,
    layout: Option<FieldLayout>,
    /// Where it was drawn last frame, for a page to bring it into view.
    area: Option<Bounds<Pixels>>,
    selecting: bool,
}

/// Where the text was drawn last frame, for the mouse and the input method.
struct FieldLayout {
    origin: Point<Pixels>,
    line: ShapedLine,
}

impl std::fmt::Debug for TextField {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // A secret's text never reaches a log.
        f.debug_struct("TextField")
            .field("secret", &self.secret)
            .field("len", &self.editor.text().len())
            .finish_non_exhaustive()
    }
}

impl EventEmitter<FieldEvent> for TextField {}

impl Focusable for TextField {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

impl TextField {
    pub fn new(text: &str, cx: &Context<Self>) -> Self {
        let settings = Settings {
            auto_pairs: false,
            ..Settings::default()
        };
        let mut editor = Editor::new(text).with_settings(settings);
        // The cursor starts at the end, as in any Mac text field.
        editor.move_cursors(Motion::DocEnd, false);
        Self {
            frame: Frame::Own,
            editor,
            focus: cx.focus_handle().tab_stop(true),
            secret: false,
            mono: false,
            icon: None,
            placeholder: SharedString::default(),
            scroll: px(0.),
            layout: None,
            area: None,
            selecting: false,
        }
    }

    /// Where it was drawn last frame.
    pub const fn area(&self) -> Option<Bounds<Pixels>> {
        self.area
    }

    #[must_use]
    pub fn secret(self) -> Self {
        Self {
            secret: true,
            ..self
        }
    }

    #[must_use]
    /// Shows the text in the code face, for URLs and the like.
    pub fn mono(self) -> Self {
        Self { mono: true, ..self }
    }

    #[must_use]
    /// Draws no box: the view it sits in does.
    pub fn frameless(self) -> Self {
        Self {
            frame: Frame::Outer,
            ..self
        }
    }

    #[must_use]
    /// Shows `icon` before the text.
    pub fn with_icon(self, icon: Icon) -> Self {
        Self {
            icon: Some(icon),
            ..self
        }
    }

    pub fn with_placeholder(self, placeholder: impl Into<SharedString>) -> Self {
        Self {
            placeholder: placeholder.into(),
            ..self
        }
    }

    /// Changes what shows while the field is empty.
    pub fn set_placeholder(&mut self, placeholder: impl Into<SharedString>) {
        self.placeholder = placeholder.into();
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

    fn act(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Editor)) {
        f(&mut self.editor);
        if !self.editor.take_changes().is_empty() {
            cx.emit(FieldEvent::Changed);
        }
        cx.notify();
    }

    fn moved(&mut self, motion: Motion, select: bool, cx: &mut Context<Self>) {
        self.act(cx, |editor| {
            // Moving without shift from a selection lands on its edge.
            let newest = editor.newest();
            if !select && !newest.is_empty() {
                let to = match motion {
                    Motion::Left | Motion::WordLeft => newest.start(),
                    _ => newest.end(),
                };
                if matches!(motion, Motion::Left | Motion::Right) {
                    editor.click(to);
                    return;
                }
            }
            editor.move_cursors(motion, select);
        });
    }

    /// What is drawn: the text, or a dot per character for a secret.
    fn shown(&self) -> SharedString {
        if self.secret {
            SharedString::from(DOT.to_string().repeat(self.editor.text().chars().count()))
        } else {
            // Shaping needs its own copy of the text.
            SharedString::from(self.editor.text().to_owned())
        }
    }

    /// An offset in the text as an offset in what is drawn.
    fn shown_offset(&self, offset: usize) -> usize {
        if self.secret {
            let text = self.editor.text();
            text.get(..offset).map_or(0, |head| head.chars().count()) * DOT.len_utf8()
        } else {
            offset
        }
    }

    /// An offset in what is drawn as an offset in the text.
    fn text_offset(&self, shown: usize) -> usize {
        if self.secret {
            let text = self.editor.text();
            text.char_indices()
                .nth(shown / DOT.len_utf8())
                .map_or(text.len(), |(at, _)| at)
        } else {
            shown.min(self.editor.text().len())
        }
    }

    fn offset_at(&self, position: Point<Pixels>) -> usize {
        self.layout.as_ref().map_or_else(
            || self.editor.text().len(),
            |layout| {
                let x = position.x - layout.origin.x + self.scroll;
                self.text_offset(layout.line.closest_index_for_x(x))
            },
        )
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
                if !v.secret {
                    let (text, _) = v.editor.copy();
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                }
            }))
            .on_action(cx.listener(|v, _: &Cut, _, cx| {
                if !v.secret {
                    let mut cut = String::new();
                    v.act(cx, |e| cut = e.cut().0);
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(cut));
                }
            }))
            .on_action(cx.listener(|v, _: &Paste, _, cx| {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    // One line: pasted line breaks become spaces, and the
                    // white space around what was copied goes.
                    let text = one_line(text.trim());
                    v.act(cx, |e| e.paste(&text, false));
                }
            }))
            .on_action(cx.listener(|_, _: &Submit, _, cx| cx.emit(FieldEvent::Submit)))
            .on_action(cx.listener(|_, _: &Next, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &Previous, window, cx| window.focus_prev(cx)))
    }
}

/// `text` with each line break as a space.
fn one_line(text: &str) -> String {
    text.replace("\r\n", " ").replace(['\n', '\r'], " ")
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let focused = self.focus.is_focused(window);
        let root = div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .h(px(HEIGHT))
            .w_full()
            .flex()
            .when(self.frame == Frame::Outer, Styled::items_center)
            .when(self.frame == Frame::Own, |d| {
                d.px(px(PAD))
                    .rounded(px(RADIUS))
                    .border_1()
                    .border_color(rgb(if focused {
                        palette.accent
                    } else {
                        palette.strong
                    }))
                    .bg(rgb(if focused { palette.work } else { palette.input }))
                    // The focus ring: a soft halo, so focus reads at a glance.
                    .when(focused, |d| {
                        d.shadow(vec![BoxShadow {
                            inset: false,
                            color: rgba(palette.focus).into(),
                            offset: point(px(0.), px(0.)),
                            blur_radius: px(0.),
                            spread_radius: px(2.),
                        }])
                    })
            })
            .cursor(CursorStyle::IBeam)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|v, _, _, _| v.selecting = false),
            );
        let root = Self::register(root, cx).when_some(self.icon, |d, which| {
            d.items_center()
                .gap(px(S2))
                .child(icon(which, ICON_FIELD, palette.muted))
        });
        root.child(FieldElement {
            view: cx.entity(),
            focused,
        })
    }
}

struct FieldElement {
    view: Entity<TextField>,
    focused: bool,
}

struct FieldFrame {
    line: ShapedLine,
    origin: Point<Pixels>,
    selection: Option<Bounds<Pixels>>,
    cursor: Option<Bounds<Pixels>>,
    selection_color: u32,
    cursor_color: u32,
}

impl Element for FieldElement {
    type RequestLayoutState = ();
    type PrepaintState = FieldFrame;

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
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (window.request_layout(text_style(), [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> FieldFrame {
        let view = self.view.read(cx);
        let palette = theme::palette(cx);
        let empty = view.editor.text().is_empty();
        let (text, color) = if empty {
            (view.placeholder.clone(), palette.muted)
        } else {
            (view.shown(), palette.work_text)
        };
        let run = TextRun {
            len: text.len(),
            font: font(if view.mono { ty::MONO } else { ty::UI }),
            color: rgb(color).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let font_size = px(if view.mono { ty::DATA } else { ty::SMALL });
        let line = window
            .text_system()
            .shape_line(text, font_size, &[run], None);
        let line_height = window.line_height();

        let newest = view.editor.newest();
        let x_of = |offset: usize| {
            if empty {
                px(0.)
            } else {
                line.x_for_index(view.shown_offset(offset))
            }
        };
        let cursor_x = x_of(newest.head);
        let scroll = scrolled(view.scroll, cursor_x, line.width, bounds.size.width);
        let top = bounds.origin.y + (bounds.size.height - line_height) / 2.;
        let origin = point(bounds.origin.x, top);
        let selection = (!newest.is_empty()).then(|| {
            let (start, end) = (x_of(newest.start()), x_of(newest.end()));
            Bounds::new(
                point(origin.x + start - scroll, top),
                size(end - start, line_height),
            )
        });
        let cursor = (self.focused && newest.is_empty()).then(|| {
            Bounds::new(
                point(origin.x + cursor_x - scroll, top),
                size(px(1.5), line_height),
            )
        });
        let frame = FieldFrame {
            line: line.clone(),
            origin: point(origin.x - scroll, top),
            selection,
            cursor,
            selection_color: palette.code.selection,
            cursor_color: palette.code.cursor,
        };
        self.view.update(cx, |view, _| {
            view.scroll = scroll;
            view.layout = Some(FieldLayout { origin, line });
            view.area = Some(bounds);
        });
        frame
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        frame: &mut FieldFrame,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.view.read(cx).focus.clone();
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.view.clone()),
            cx,
        );
        let line_height = window.line_height();
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if let Some(selection) = frame.selection {
                window.paint_quad(fill(selection, rgb(frame.selection_color)));
            }
            // Painting only fails when glyphs cannot be rasterised; the
            // field then shows nothing, which the next frame retries.
            frame
                .line
                .paint(
                    frame.origin,
                    line_height,
                    gpui::TextAlign::Left,
                    None,
                    window,
                    cx,
                )
                .ok();
            if let Some(cursor) = frame.cursor {
                window.paint_quad(fill(cursor, rgb(frame.cursor_color)));
            }
        });
    }
}

impl EntityInputHandler for TextField {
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
        if self.secret {
            // The input method gets dots, never the secret.
            return Some(DOT.to_string().repeat(buffer.slice(range).chars().count()));
        }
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
        let text = one_line(text);
        self.act(cx, |e| e.replace_text_in_range(range_utf16, &text));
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
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.layout.as_ref()?;
        let offset = self.editor.buffer().from_utf16(range_utf16.start);
        let x = layout.line.x_for_index(self.shown_offset(offset));
        Some(Bounds::new(
            point(layout.origin.x + x - self.scroll, layout.origin.y),
            size(px(1.), window.line_height()),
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

/// The text's box: the rest of the field's row, at the field's full
/// height. A percentage size does not resolve inside the field's box: it
/// came out zero high, and nothing in the field was drawn.
fn text_style() -> Style {
    let default = Style::default();
    Style {
        flex_grow: 1.,
        flex_basis: px(0.).into(),
        min_size: gpui::Size {
            width: px(0.).into(),
            ..default.min_size
        },
        align_self: Some(gpui::AlignSelf::Stretch),
        ..default
    }
}

/// How far to scroll the text left so the cursor stays in view: just
/// enough, and never past the text's end, so a field that grows (or was
/// filled before it had a width) shows as much text as fits.
fn scrolled(current: Pixels, cursor_x: Pixels, text_width: Pixels, width: Pixels) -> Pixels {
    // The cursor's own width at the end.
    let room = px(2.);
    let wanted = if cursor_x - current > width - room {
        cursor_x - width + room
    } else if cursor_x < current {
        cursor_x
    } else {
        current
    };
    wanted
        .min((text_width - width + room).max(px(0.)))
        .max(px(0.))
}

#[cfg(test)]
mod tests {
    use gpui::px;

    use super::{one_line, scrolled, text_style};

    #[test]
    fn a_field_filled_before_it_had_a_width_shows_its_text_once_it_has_one() {
        // First frame: no width yet, so the text scrolls to its end.
        let first = scrolled(px(0.), px(400.), px(400.), px(0.));
        assert_eq!(first, px(402.));
        // Then the field is 880 wide: all 400 px of text fit, unscrolled.
        assert_eq!(scrolled(first, px(400.), px(400.), px(880.)), px(0.));
        // Text wider than the field keeps the cursor at the end in view.
        assert_eq!(scrolled(px(0.), px(1000.), px(1000.), px(880.)), px(122.));
        // Moving to the start scrolls back.
        assert_eq!(scrolled(px(122.), px(0.), px(1000.), px(880.)), px(0.));
    }

    #[test]
    fn the_text_fills_the_field_without_a_percentage_size() {
        let style = text_style();
        // Sized by the field's flex row, not by a percentage of a box
        // that has no definite inner size.
        assert_eq!(style.size, gpui::Style::default().size);
        assert!(style.flex_grow > 0.);
        assert_eq!(style.align_self, Some(gpui::AlignSelf::Stretch));
    }

    #[test]
    fn line_breaks_become_spaces_and_spaces_stay() {
        assert_eq!(one_line(" "), " ");
        assert_eq!(one_line("a\r\nb\nc\rd"), "a b c d");
        assert_eq!(one_line("postgres://h/db\n".trim()), "postgres://h/db");
        assert_eq!(one_line(""), "");
    }
}
