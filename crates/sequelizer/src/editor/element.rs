//! Drawing the editor: only the lines in view are shaped, each once per
//! frame, with one text run per highlighted token.

use gpui::{
    App, Bounds, ContentMask, Element, ElementId, ElementInputHandler, Entity, Font, FontStyle,
    FontWeight, GlobalElementId, Hsla, InspectorElementId, LayoutId, PaintQuad, Pixels, ShapedLine,
    SharedString, Style, TextRun, UnderlineStyle, Window, fill, font, point, px, relative, rgb,
    rgba, size,
};
use sequelizer_sql::Highlight;

use super::{Ghost, Layout, Row, SqlEditor};
use crate::theme::Code;
use crate::theme::{self, Palette};
use crate::units::px_of;

use crate::theme::ty;

const FAMILY: &str = ty::MONO;
const FONT_SIZE: f32 = ty::CODE;
pub(super) const LINE_HEIGHT: f32 = ty::LH_CODE;
/// Space before the line numbers, and between them and the text.
const GUTTER_LEFT: f32 = 16.0;
const GUTTER_RIGHT: f32 = 4.0;
/// Room left of the text for the cursor's width.
const CURSOR_ROOM: f32 = 2.0;
pub(super) const TEXT_PAD: f32 = 8.0;
/// Between the cursor and the hint on its empty line.
const HINT_GAP: f32 = 6.0;
/// Where room made above a statement starts and ends, from each side.
pub(super) const ROOM_LEFT: f32 = 12.0;

pub struct EditorElement {
    view: Entity<SqlEditor>,
}

impl EditorElement {
    pub const fn new(view: Entity<SqlEditor>) -> Self {
        Self { view }
    }
}

/// What prepaint worked out for paint.
pub struct Frame {
    layout: Layout,
    /// Where each of `layout.lines` is drawn.
    text: Vec<gpui::Point<Pixels>>,
    gutter: Vec<(gpui::Point<Pixels>, ShapedLine)>,
    quads: Vec<PaintQuad>,
    cursors: Vec<PaintQuad>,
    /// Lines a proposed change takes out, where they are drawn.
    ghosts: Vec<(gpui::Point<Pixels>, ShapedLine)>,
}

fn style_font(weight: FontWeight, italic: bool) -> Font {
    Font {
        weight,
        style: if italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        },
        ..font(FAMILY)
    }
}

pub(crate) fn ink(code: &Code, highlight: Highlight) -> (u32, FontWeight, bool) {
    match highlight {
        Highlight::Keyword => (code.keyword, ty::REGULAR, false),
        Highlight::Type => (code.type_name, ty::REGULAR, false),
        Highlight::Function => (code.function, ty::REGULAR, false),
        Highlight::String => (code.string, ty::REGULAR, false),
        Highlight::Number => (code.number, ty::REGULAR, false),
        Highlight::Comment => (code.comment, ty::REGULAR, true),
        Highlight::Operator | Highlight::Punctuation => (code.operator, ty::REGULAR, false),
        Highlight::Parameter => (code.parameter, ty::REGULAR, false),
        Highlight::Error => (code.error, ty::REGULAR, false),
        Highlight::Identifier => (code.text, ty::REGULAR, false),
    }
}

/// Runs covering all of `len` bytes: highlighted spans, plain text between.
fn runs(
    spans: &[(std::ops::Range<usize>, Highlight)],
    len: usize,
    code: &Code,
    marked: Option<std::ops::Range<usize>>,
    error: Option<std::ops::Range<usize>>,
) -> Vec<TextRun> {
    let plain = |n: usize| TextRun {
        len: n,
        font: style_font(ty::REGULAR, false),
        color: rgb(code.text).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let mut out = Vec::with_capacity(spans.len() * 2 + 1);
    let mut at = 0;
    for (range, highlight) in spans {
        let (start, end) = (range.start.max(at).min(len), range.end.min(len));
        if start > at {
            out.push(plain(start - at));
        }
        if end > start {
            let (color, weight, italic) = ink(code, *highlight);
            out.push(TextRun {
                len: end - start,
                font: style_font(weight, italic),
                color: rgb(color).into(),
                ..plain(0)
            });
            at = end;
        }
    }
    if len > at {
        out.push(plain(len - at));
    }
    // Text being composed by an input method is underlined; where the
    // server found an error gets a wavy line in the error colour.
    if let Some(marked) = marked {
        underline(&mut out, &marked, None, false);
    }
    if let Some(error) = error {
        underline(&mut out, &error, Some(rgb(code.error).into()), true);
    }
    out
}

/// Underlines the runs overlapping `range`, in `color` or the run's own.
fn underline(
    runs: &mut [TextRun],
    range: &std::ops::Range<usize>,
    color: Option<Hsla>,
    wavy: bool,
) {
    let mut pos = 0;
    for run in runs {
        let end = pos + run.len;
        if pos < range.end && end > range.start {
            run.underline = Some(UnderlineStyle {
                color: Some(color.unwrap_or(run.color)),
                thickness: px(1.),
                wavy,
            });
        }
        pos = end;
    }
}

/// The part of `range` (in the text) that falls on the line at `line`,
/// relative to the line's start.
fn on_line(
    range: Option<&std::ops::Range<usize>>,
    line: &std::ops::Range<usize>,
) -> Option<std::ops::Range<usize>> {
    range.and_then(|m| {
        (m.start < line.end + 1 && m.end > line.start)
            .then(|| m.start.saturating_sub(line.start)..m.end.min(line.end) - line.start)
    })
}

/// The width of one character, of the gutter, and where the text goes.
fn metrics(
    text_system: &gpui::WindowTextSystem,
    bounds: Bounds<Pixels>,
    line_count: usize,
    font_size: Pixels,
) -> (Pixels, Pixels, Bounds<Pixels>) {
    let char_width = shape_number(text_system, 0, 0, font_size).width;
    let digits = line_count
        .checked_ilog10()
        .map_or(1, |d| d as usize + 1)
        .max(2);
    let gutter_width = char_width * px_of(digits) + px(GUTTER_LEFT + GUTTER_RIGHT);
    let text_bounds = Bounds::new(
        point(
            bounds.origin.x + gutter_width + px(TEXT_PAD),
            bounds.origin.y + px(TEXT_PAD),
        ),
        size(
            bounds.size.width - gutter_width - px(TEXT_PAD * 2.),
            bounds.size.height - px(TEXT_PAD),
        ),
    );
    (char_width, gutter_width, text_bounds)
}

/// The selected part of one line, if any.
fn selection_quads(
    shaped: &ShapedLine,
    range: std::ops::Range<usize>,
    selections: &[sequelizer_editor::Selection],
    origin: gpui::Point<Pixels>,
    line_height: Pixels,
    char_width: Pixels,
    color: gpui::Rgba,
) -> impl Iterator<Item = PaintQuad> {
    selections.iter().filter_map(move |s| {
        let (start, end) = (s.start(), s.end());
        if s.is_empty() || end < range.start || start > range.end {
            return None;
        }
        let x0 = shaped.x_for_index(start.max(range.start) - range.start);
        let x1 = if end > range.end {
            // Selected past the end of the line: show the line break.
            shaped.width + char_width
        } else {
            shaped.x_for_index(end - range.start)
        };
        (x1 > x0).then(|| {
            fill(
                Bounds::new(point(origin.x + x0, origin.y), size(x1 - x0, line_height)),
                color,
            )
        })
    })
}

/// A bar for each of `selections`' cursors on the line `shaped`, which
/// covers `range` of the text and is drawn at `at`.
fn cursor_quads<'a>(
    shaped: &ShapedLine,
    range: &std::ops::Range<usize>,
    selections: impl Iterator<Item = &'a sequelizer_editor::Selection>,
    at: gpui::Point<Pixels>,
    line_height: Pixels,
    ink: gpui::Rgba,
) -> impl Iterator<Item = PaintQuad> {
    selections.map(move |selection| {
        let x = shaped.x_for_index(selection.head - range.start);
        let bar = Bounds::new(point(at.x + x, at.y), size(px(2.), line_height));
        fill(bar, ink)
    })
}

/// Buffer line `line`, highlighted, shaped to draw.
fn shape_text(
    view: &SqlEditor,
    line: usize,
    marked: Option<&std::ops::Range<usize>>,
    code: &Code,
    text_system: &gpui::WindowTextSystem,
    font_size: Pixels,
) -> ShapedLine {
    let buffer = view.editor.buffer();
    let range = buffer.line_range(line);
    // Shaping needs its own copy of the line's text.
    let content = SharedString::from(buffer.line(line).to_owned());
    text_system.shape_line(
        content,
        font_size,
        &runs(
            view.highlights.spans(line),
            range.len(),
            code,
            on_line(marked, &range),
            on_line(view.error.as_ref(), &range),
        ),
        None,
    )
}

/// The text drawn on rows that aren't the buffer's lines, among `rows`:
/// lines a proposed change removes, and the hint on an empty line.
fn ghost_text(
    view: &SqlEditor,
    rows: std::ops::Range<usize>,
    palette: &Palette,
    window: &Window,
    font_size: Pixels,
    at: impl Fn(usize) -> gpui::Point<Pixels>,
) -> Vec<(gpui::Point<Pixels>, ShapedLine)> {
    let text_system = window.text_system();
    let lines = view.editor.buffer().line_count();
    let removed = rows.filter_map(|row| match view.rows.at(row, lines) {
        Some(Row::Ghost(Ghost::Removed(text))) => Some((
            at(row),
            faint(text_system, text, palette.danger, true, font_size),
        )),
        _ => None,
    });
    let hint = view
        .hint_line(view.focus.is_focused(window))
        .map(|(line, hint)| {
            // Clear of the cursor drawn at the line's start.
            let place = at(view.rows.row_of(line)) + point(px(HINT_GAP), px(0.));
            (
                place,
                faint(text_system, hint, palette.code.comment, false, font_size),
            )
        });
    removed.chain(hint).collect()
}

/// Text that isn't the buffer's, in `color`: a line a proposed change
/// removes (struck through), or a hint.
fn faint(
    text_system: &gpui::WindowTextSystem,
    text: &SharedString,
    color: u32,
    strike: bool,
    font_size: Pixels,
) -> ShapedLine {
    let run = TextRun {
        len: text.len(),
        font: style_font(ty::REGULAR, false),
        color: rgb(color).into(),
        background_color: None,
        underline: None,
        strikethrough: strike.then(|| gpui::StrikethroughStyle {
            thickness: px(1.),
            color: Some(rgb(color).into()),
        }),
    };
    // Shaping keeps its own handle on the text.
    text_system.shape_line(text.clone(), font_size, &[run], None)
}

/// A line number's colour: brighter on the cursor's line.
const fn gutter_ink(code: &Code, current: bool) -> u32 {
    if current {
        code.gutter_current
    } else {
        code.gutter
    }
}

/// A gutter line number.
fn shape_number(
    text_system: &gpui::WindowTextSystem,
    number: usize,
    color: u32,
    font_size: Pixels,
) -> ShapedLine {
    let number = SharedString::from(number.to_string());
    let run = TextRun {
        len: number.len(),
        font: style_font(ty::REGULAR, false),
        color: rgb(color).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    text_system.shape_line(number, font_size, &[run], None)
}

impl Element for EditorElement {
    type RequestLayoutState = ();
    type PrepaintState = Option<Frame>;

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
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Frame> {
        let font_size = px(FONT_SIZE);
        let line_height = px(LINE_HEIGHT);
        let text_system = window.text_system();
        let line_count = self.view.read(cx).editor.buffer().line_count();
        let (char_width, gutter_width, text_bounds) =
            metrics(text_system, bounds, line_count, font_size);
        self.view.update(cx, |v, _| {
            v.scroll_to_cursor(text_bounds, line_height, char_width);
            v.keep_text_in_view(text_bounds.size.width, char_width);
        });

        let view = self.view.read(cx);
        let palette = theme::palette(cx);
        let code = &palette.code;
        let buffer = view.editor.buffer();
        let scroll = view.scroll;
        let (first_row, last_row) = view.visible_rows(text_bounds.size.height, line_height);
        let added: &[usize] = view.added_lines();
        let marked = view.editor.marked_range();
        let selections = view.editor.selections();
        let cursor_lines = view.cursor_lines();

        let top_of = |row: usize| text_bounds.origin.y + line_height * px_of(row) - scroll.y;
        let full_row = |top: Pixels| {
            Bounds::new(
                point(bounds.origin.x + gutter_width, top),
                size(bounds.size.width - gutter_width, line_height),
            )
        };
        let left = text_bounds.origin.x - scroll.x;
        let mut quads = Vec::new();
        let mut cursors = Vec::new();
        let mut text = Vec::with_capacity(last_row - first_row);
        let mut gutter = Vec::with_capacity(last_row - first_row);
        let mut shaped_lines = Vec::with_capacity(last_row - first_row);
        let mut first = None;

        for row in first_row..last_row {
            let line = match view.rows.at(row, line_count) {
                Some(Row::Line(line)) => line,
                Some(Row::Ghost(Ghost::Removed(_))) => {
                    // A line the change takes out, on red.
                    quads.push(fill(full_row(top_of(row)), rgb(palette.removed)));
                    continue;
                }
                Some(Row::Ghost(Ghost::Blank)) | None => continue,
            };
            first.get_or_insert(line);
            let range = buffer.line_range(line);
            let shaped = shape_text(view, line, marked.as_ref(), code, text_system, font_size);
            let top = top_of(row);
            if added.contains(&line) {
                quads.push(fill(full_row(top), rgb(palette.added)));
            } else if !view.read_only && cursor_lines.contains(&line) {
                quads.push(fill(full_row(top), rgb(code.current_line)));
            }
            quads.extend(selection_quads(
                &shaped,
                range.clone(),
                selections,
                point(left, top),
                line_height,
                char_width,
                rgba(code.selection),
            ));
            cursors.extend(cursor_quads(
                &shaped,
                &range,
                selections.iter().filter(|s| buffer.line_of(s.head) == line),
                point(left, top),
                line_height,
                rgb(code.cursor),
            ));
            let number = shape_number(
                text_system,
                line + 1,
                gutter_ink(code, !view.read_only && cursor_lines.contains(&line)),
                font_size,
            );
            let x = bounds.origin.x + gutter_width - px(GUTTER_RIGHT) - number.width;
            gutter.push((point(x, top), number));
            text.push(point(left, top));
            shaped_lines.push(shaped);
        }

        let at = |row| point(left, top_of(row));
        let ghosts = ghost_text(view, first_row..last_row, palette, window, font_size, at);
        Some(Frame {
            layout: Layout {
                text_origin: text_bounds.origin,
                bounds: text_bounds,
                line_height,
                char_width,
                first_line: first.unwrap_or(0),
                lines: shaped_lines,
            },
            text,
            ghosts,
            gutter,
            quads,
            cursors,
        })
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        frame: &mut Option<Frame>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(frame) = frame.take() else {
            return;
        };
        let focus = self.view.read(cx).focus.clone();
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.view.clone()),
            cx,
        );
        let line_height = frame.layout.line_height;
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            window.with_content_mask(
                Some(ContentMask {
                    // Text scrolled sideways stops short of the line
                    // numbers, leaving room for a cursor at the start.
                    bounds: Bounds::from_corners(
                        point(
                            frame.layout.bounds.origin.x - px(CURSOR_ROOM),
                            bounds.origin.y,
                        ),
                        bounds.bottom_right(),
                    ),
                }),
                |window| {
                    for quad in frame.quads {
                        window.paint_quad(quad);
                    }
                    for (origin, line) in frame
                        .text
                        .iter()
                        .zip(&frame.layout.lines)
                        .chain(frame.ghosts.iter().map(|(o, l)| (o, l)))
                    {
                        // A failed glyph raster leaves one line blank; the rest still draws.
                        line.paint(
                            *origin,
                            line_height,
                            gpui::TextAlign::Left,
                            None,
                            window,
                            cx,
                        )
                        .ok();
                    }
                    if focus.is_focused(window) {
                        for cursor in frame.cursors {
                            window.paint_quad(cursor);
                        }
                    }
                },
            );
            for (origin, number) in &frame.gutter {
                number
                    .paint(
                        *origin,
                        line_height,
                        gpui::TextAlign::Left,
                        None,
                        window,
                        cx,
                    )
                    .ok();
            }
        });
        let layout = frame.layout;
        self.view.update(cx, |v, _| v.layout = Some(layout));
    }
}

#[cfg(test)]
mod tests {
    use super::on_line;

    #[test]
    fn a_range_is_cut_to_each_line_it_touches() {
        // Lines "ab\n" (0..2) and "cde" (3..6); the range covers "b\ncd".
        let range = 1..5;
        assert_eq!(on_line(Some(&range), &(0..2)), Some(1..2));
        assert_eq!(on_line(Some(&range), &(3..6)), Some(0..2));
        // A line it does not reach, and no range at all.
        assert_eq!(on_line(Some(&(4..5)), &(0..2)), None);
        assert_eq!(on_line(None, &(0..2)), None);
        // An error at the very end of a line still marks that line.
        assert_eq!(on_line(Some(&(2..3)), &(0..2)), Some(2..2));
    }
}
