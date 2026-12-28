//! Drawing a result: a sticky header, a hairline under each row, the
//! selection, and only the cells on screen, each shaped from at most what
//! fits its column.

use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, ContentMask, CursorStyle, Element, ElementId, Entity, FontWeight, GlobalElementId,
    Hitbox, HitboxBehavior, Hsla, InspectorElementId, LayoutId, PaintQuad, Pixels, Point,
    ShapedLine, SharedString, Style, TextRun, Window, fill, font, point, px, quad, relative, rgb,
    rgba, size,
};
use sequelizer_engine::chart::{number, written_plain};
use sequelizer_engine::result::{Cell, ResultColumn};

use super::cache::Pages;
use super::selection::At;
use super::{BENCH_FRAMES, ResultGrid, Source, State};
use crate::theme::size::{SCROLL_THUMB, SCROLL_THUMB_MIN, SCROLL_TRACK};
use crate::theme::ty;
use crate::theme::{self, Palette};
use crate::units;

const FAMILY: &str = ty::MONO;
const FONT_SIZE: f32 = ty::DATA;
const ROW_HEIGHT: f32 = ty::ROW_DATA;
const HEADER_HEIGHT: f32 = 28.0;
const PAD: f32 = 10.0;
/// A letter's width against its size, in the font data is drawn in.
const LETTER: f32 = 0.6;
/// Room for the scroll bar after the last column.
const BAR_ROOM: f32 = 16.;
/// Characters a column is sized for at most from its first rows.
const WIDEST: usize = 40;

/// What the element measured, kept by the view for scrolling.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    pub row_height: Pixels,
    pub body: gpui::Size<Pixels>,
    pub content_width: Pixels,
}

impl Metrics {
    /// How far the body scrolls at most, each way, for `rows` rows.
    pub fn most(&self, rows: u64) -> Point<Pixels> {
        let height = self.row_height * units::px_of(usize::try_from(rows).unwrap_or(usize::MAX));
        let max_y = (height - self.body.height + self.row_height).max(px(0.));
        let max_x = (self.content_width - self.body.width).max(px(0.));
        point(max_x, max_y)
    }

    /// `scroll` kept within the content.
    pub fn clamp(&self, scroll: Point<Pixels>, rows: u64) -> Point<Pixels> {
        let most = self.most(rows);
        point(
            scroll.x.clamp(px(0.), most.x),
            scroll.y.clamp(px(0.), most.y),
        )
    }
}

/// Which way a scroll bar runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    Down,
    Across,
}

/// A scroll bar: the band along the body's edge that takes the mouse,
/// the thumb drawn in it, and the scroll its far end stands for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bar {
    pub axis: Axis,
    pub track: Bounds<Pixels>,
    pub thumb: Bounds<Pixels>,
    pub most: Pixels,
}

impl Bar {
    /// The scroll that puts the thumb's start at `at` along the track
    /// (`at` is a window coordinate on the bar's axis).
    pub fn scroll_at(&self, at: Pixels) -> Pixels {
        let (start, room) = match self.axis {
            Axis::Down => (
                self.track.origin.y,
                self.track.size.height - self.thumb.size.height,
            ),
            Axis::Across => (
                self.track.origin.x,
                self.track.size.width - self.thumb.size.width,
            ),
        };
        if room <= px(0.) {
            return px(0.);
        }
        (self.most * ((at - start) / room).clamp(0., 1.)).max(px(0.))
    }

    /// Where `position` is along the bar's axis.
    pub const fn along(&self, position: Point<Pixels>) -> Pixels {
        match self.axis {
            Axis::Down => position.y,
            Axis::Across => position.x,
        }
    }

    /// Where the thumb starts along the bar's axis.
    pub const fn thumb_start(&self) -> Pixels {
        match self.axis {
            Axis::Down => self.thumb.origin.y,
            Axis::Across => self.thumb.origin.x,
        }
    }
}

/// The scroll bars over `body`, for content scrolling at most `most` and
/// now at `scroll`: one each way the content is larger than the body.
/// The thumb's length is the body's share of the content, and its place
/// the scroll's share of the most, so it says how much there is and
/// where the view is in it.
pub fn bars(body: Bounds<Pixels>, most: Point<Pixels>, scroll: Point<Pixels>) -> [Option<Bar>; 2] {
    let band = px(SCROLL_TRACK);
    let thick = px(SCROLL_THUMB);
    let inset = (band - thick) / 2.;
    let down = most.y > px(0.);
    let across = most.x > px(0.);
    let place = |length: Pixels, seen: Pixels, most: Pixels, at: Pixels| {
        let thumb =
            (length * (seen / (seen + most))).clamp(px(SCROLL_THUMB_MIN).min(length), length);
        let offset = if most > px(0.) {
            (length - thumb) * (at / most).clamp(0., 1.)
        } else {
            px(0.)
        };
        (offset, thumb)
    };
    let vertical = down.then(|| {
        let length = body.size.height - if across { band } else { px(0.) };
        let track = Bounds::new(
            point(body.origin.x + body.size.width - band, body.origin.y),
            size(band, length),
        );
        let (offset, thumb) = place(length, body.size.height, most.y, scroll.y);
        Bar {
            axis: Axis::Down,
            track,
            thumb: Bounds::new(
                point(track.origin.x + inset, track.origin.y + offset),
                size(thick, thumb),
            ),
            most: most.y,
        }
    });
    let horizontal = across.then(|| {
        let length = body.size.width - if down { band } else { px(0.) };
        let track = Bounds::new(
            point(body.origin.x, body.origin.y + body.size.height - band),
            size(length, band),
        );
        let (offset, thumb) = place(length, body.size.width, most.x, scroll.x);
        Bar {
            axis: Axis::Across,
            track,
            thumb: Bounds::new(
                point(track.origin.x + offset, track.origin.y + inset),
                size(thumb, thick),
            ),
            most: most.x,
        }
    });
    [vertical, horizontal]
}

/// Where the body and its columns were drawn, for the mouse and for
/// keeping the selection in view. Rebuilt each frame from the widths the
/// frame measured.
#[derive(Debug)]
pub struct Layout {
    body: Bounds<Pixels>,
    widths: Vec<Pixels>,
    row_height: Pixels,
    bars: [Option<Bar>; 2],
}

impl Layout {
    /// The scroll bar under `position`, if any.
    pub fn bar_hit(&self, position: Point<Pixels>) -> Option<Bar> {
        self.bars
            .iter()
            .flatten()
            .find(|bar| bar.track.contains(&position))
            .copied()
    }

    /// The scroll bar running `axis`, if the content needs one.
    pub fn bar(&self, axis: Axis) -> Option<Bar> {
        self.bars
            .iter()
            .flatten()
            .find(|bar| bar.axis == axis)
            .copied()
    }

    /// The cell under `position`: past the last column is the last
    /// column; past the last row, or outside the body, is nothing.
    pub fn hit(&self, position: Point<Pixels>, scroll: Point<Pixels>, rows: u64) -> Option<At> {
        if !self.body.contains(&position) {
            return None;
        }
        let y = position.y - self.body.origin.y + scroll.y;
        let row = u64::try_from(units::index_of(y / self.row_height, usize::MAX)).ok()?;
        if row >= rows {
            return None;
        }
        let x = position.x - self.body.origin.x + scroll.x;
        let mut right = px(0.);
        let column = self
            .widths
            .iter()
            .position(|width| {
                right += *width;
                x < right
            })
            .or_else(|| self.widths.len().checked_sub(1))?;
        Some(At { row, column })
    }

    /// The column whose header is under `position`, if it is over the
    /// header strip above the body.
    pub fn header_hit(&self, position: Point<Pixels>, scroll: Point<Pixels>) -> Option<usize> {
        let top = self.body.origin.y - px(HEADER_HEIGHT);
        let left = self.body.origin.x;
        if position.y < top
            || position.y >= self.body.origin.y
            || position.x < left
            || position.x >= left + self.body.size.width
        {
            return None;
        }
        let x = position.x - left + scroll.x;
        let mut right = px(0.);
        self.widths.iter().position(|width| {
            right += *width;
            x < right
        })
    }

    /// The point under `column`'s header, at its left, in the window.
    pub fn under_header(&self, column: usize, scroll: Point<Pixels>) -> Point<Pixels> {
        let cell = At { row: 0, column };
        point(self.below(cell, scroll).x, self.body.origin.y)
    }

    /// The point just under `cell`'s bottom-left corner, in the window:
    /// where a peek at it opens.
    pub fn below(&self, cell: At, scroll: Point<Pixels>) -> Point<Pixels> {
        let top = self.row_height * px_of(usize::try_from(cell.row).unwrap_or(usize::MAX));
        let left = self
            .widths
            .iter()
            .take(cell.column)
            .fold(px(0.), |sum, w| sum + *w);
        point(
            self.body.origin.x + left - scroll.x,
            self.body.origin.y + top + self.row_height - scroll.y,
        )
    }

    /// Where `cell` is drawn, in the window.
    pub fn cell_bounds(&self, cell: At, scroll: Point<Pixels>) -> Bounds<Pixels> {
        let below = self.below(cell, scroll);
        let width = self.widths.get(cell.column).copied().unwrap_or(px(0.));
        Bounds::new(
            point(below.x, below.y - self.row_height),
            size(width, self.row_height),
        )
    }

    /// `scroll` moved as little as needed to show `cell` whole.
    pub fn reveal(&self, cell: At, scroll: Point<Pixels>, row_height: Pixels) -> Point<Pixels> {
        let top = row_height * px_of(usize::try_from(cell.row).unwrap_or(usize::MAX));
        let y = if top < scroll.y {
            top
        } else if top + row_height > scroll.y + self.body.size.height {
            top + row_height - self.body.size.height
        } else {
            scroll.y
        };
        let left = self
            .widths
            .iter()
            .take(cell.column)
            .fold(px(0.), |sum, w| sum + *w);
        let width = self.widths.get(cell.column).copied().unwrap_or(px(0.));
        let x = if left < scroll.x || width > self.body.size.width {
            left
        } else if left + width > scroll.x + self.body.size.width {
            left + width - self.body.size.width
        } else {
            scroll.x
        };
        point(x, y)
    }
}

pub struct GridElement {
    view: Entity<ResultGrid>,
}

impl GridElement {
    pub const fn new(view: Entity<ResultGrid>) -> Self {
        Self { view }
    }
}

pub struct Frame {
    started: Instant,
    quads: Vec<PaintQuad>,
    header: Vec<(Point<Pixels>, ShapedLine)>,
    cells: Vec<(Point<Pixels>, ShapedLine)>,
    body: Bounds<Pixels>,
    header_strip: Bounds<Pixels>,
    pressed: Hitbox,
    /// Row numbers down the left, when the rows are numbered.
    numbers: Vec<(Point<Pixels>, ShapedLine)>,
    gutter_strip: Bounds<Pixels>,
    /// The ring around the cell picked, drawn within the body.
    picked_ring: Option<PaintQuad>,
    row_height: Pixels,
    /// The scroll bars' thumbs, drawn over everything.
    thumbs: Vec<PaintQuad>,
}

/// The part of a cell its tint covers: never the row numbers or the header
/// it is scrolled under.
fn in_view(cell: Bounds<Pixels>, body: Bounds<Pixels>) -> Bounds<Pixels> {
    cell.intersect(&body)
}

/// Digits the gutter is sized for: the largest row number it may show,
/// at least three, so it doesn't widen as the first rows scroll by.
fn digits(rows: u64) -> usize {
    let mut n = rows.max(1);
    let mut count = 0;
    while n > 0 {
        n /= 10;
        count += 1;
    }
    count.max(3)
}

/// A run of cell text in the code face.
fn run(len: usize, color: Hsla, weight: FontWeight) -> TextRun {
    styled_run(len, color, font(FAMILY), weight)
}

fn styled_run(len: usize, color: Hsla, face: gpui::Font, weight: FontWeight) -> TextRun {
    TextRun {
        len,
        font: gpui::Font { weight, ..face },
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

/// The first line of `text`, cut to `room` characters with an ellipsis.
fn fit(text: &str, room: usize) -> SharedString {
    let line = text.lines().next().unwrap_or("");
    let more = line.chars().nth(room).is_some() || line.len() < text.trim_end().len();
    if more {
        let kept: String = line.chars().take(room.saturating_sub(1)).collect();
        SharedString::from(format!("{kept}…"))
    } else {
        // Shaping takes an owned string.
        SharedString::from(line.to_owned())
    }
}

fn px_of(n: usize) -> f32 {
    units::px_of(n)
}

/// `text` with its thousands separated, where the query worked it out: a
/// table's own values are shown as they are kept (a flight's number, a
/// time as HHMM), and a year, a key or a code is no amount.
fn figure(column: &ResultColumn, text: &str) -> Option<String> {
    if !column.numeric || column.from.is_some() {
        return None;
    }
    let shown = units::separated(text)?;
    let value = number(text)?;
    (!written_plain(&column.name, value)).then_some(shown)
}

/// Whether a column's values are codes with names: they read from the
/// left, each with its name after it.
fn coded(grid: &ResultGrid, column: usize) -> bool {
    grid.told_of(column)
        .is_some_and(|told| !told.codes.is_empty())
}

/// A column's heading in characters: its name, and its type after it.
fn heading(column: &ResultColumn) -> usize {
    column.name.chars().count() + 1 + column.type_name.chars().count()
}

/// Column widths from the header and the first rows, in characters.
/// Asked once: those rows may be let go, and a column stays as wide.
pub(super) fn widths(source: &Source, columns: &[ResultColumn], pages: &Pages) -> Box<[usize]> {
    let worked_out = !matches!(source, Source::Keyset(_));
    columns
        .iter()
        .enumerate()
        .map(|(column, c)| {
            let widest = (0..100_u64)
                .filter_map(|row| pages.row(row))
                .filter_map(|(page, row)| match page.cell(row, column) {
                    Some(Cell::Text { text, .. }) => {
                        let long = text.lines().next().unwrap_or("").chars().count();
                        Some(
                            worked_out
                                .then(|| figure(c, text))
                                .flatten()
                                .map_or(long, |shown| shown.len()),
                        )
                    }
                    Some(Cell::Null) => Some(4),
                    None => None,
                })
                .max()
                .unwrap_or(0);
            widest.max(heading(c)).clamp(4, WIDEST)
        })
        .collect()
}

/// How wide `grid` is drawn, its row numbers and scroll bar included.
pub(super) fn whole_width(grid: &super::Rows) -> f32 {
    let numbers = digits(grid.span().max(grid.numbered()));
    let letters: usize = grid.rooms.iter().sum::<usize>() + numbers;
    let sides = grid.columns.len() + 1;
    px_of(letters).mul_add(FONT_SIZE * LETTER, px_of(sides) * PAD * 2.) + BAR_ROOM
}

impl Element for GridElement {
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

    #[expect(
        clippy::too_many_lines,
        reason = "one pass over the visible rows and columns; split, it would pass a dozen values around"
    )]
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Frame> {
        let started = Instant::now();
        let font_size = px(FONT_SIZE);
        let row_height = px(ROW_HEIGHT);
        let header_height = px(HEADER_HEIGHT);
        let text_system = window.text_system();
        let char_width = text_system
            .shape_line(
                SharedString::new_static("0"),
                font_size,
                &[run(1, Hsla::default(), ty::REGULAR)],
                None,
            )
            .width;

        let grid = self.view.read(cx);
        let palette: &Palette = theme::palette(cx);
        let State::Rows(rows) = &grid.state else {
            return None;
        };
        let extent = rows.span();
        // Each column's room in characters, and its width from that, so
        // text is cut by the same count it was measured with.
        let rooms = &rows.rooms;
        let widths: Vec<Pixels> = rooms
            .iter()
            .map(|chars| char_width * px_of(*chars) + px(PAD * 2.))
            .collect();
        let content_width = widths.iter().fold(px(0.), |sum, w| sum + *w);
        // The gutter stays put while the columns scroll sideways.
        let gutter = char_width * px_of(digits(extent.max(rows.numbered()))) + px(PAD * 2.);
        let body = Bounds::new(
            point(bounds.origin.x + gutter, bounds.origin.y + header_height),
            size(
                bounds.size.width - gutter,
                bounds.size.height - header_height,
            ),
        );
        let metrics = Metrics {
            row_height,
            body: body.size,
            content_width,
        };
        let scroll = metrics.clamp(rows.scroll, extent);

        let first_row =
            u64::try_from(units::index_of(scroll.y / row_height, usize::MAX)).unwrap_or(0);
        let on_screen = u64::try_from(units::index_of(body.size.height / row_height, usize::MAX))
            .unwrap_or(0)
            + 2;
        let visible = first_row.min(extent)..(first_row + on_screen).min(extent);

        // Columns on screen, with their left edge in content coordinates.
        let mut x = px(0.);
        let mut columns = Vec::new();
        for (index, width) in widths.iter().enumerate() {
            if x + *width > scroll.x && x < scroll.x + body.size.width {
                columns.push((index, x, *width));
            }
            x += *width;
        }

        // Rows from before a read of the table again are dimmed until
        // the new ones come.
        let text = if rows.reloading.is_some() {
            rgb(palette.muted).into()
        } else {
            rgb(palette.work_text).into()
        };
        let muted: Hsla = rgb(palette.muted).into();
        let line: Hsla = rgb(palette.line).into();
        let edge: Hsla = rgb(palette.border).into();
        // Selected cells: the editor's selection tint while the grid has
        // the keys, a quiet grey when it doesn't, as macOS lists do.
        let focused = grid.focus.is_focused(window);
        let chosen: Hsla = if focused {
            rgba(palette.code.selection).into()
        } else {
            rgb(palette.line).into()
        };
        let ring: Hsla = rgb(palette.accent).into();
        // Link columns (foreign keys), by place among the result's.
        let links: Vec<bool> = rows
            .columns
            .iter()
            .map(|c| grid.links.contains(&c.name))
            .collect();
        let selection = rows.selection;
        let column_count = rows.columns.len();
        // Pending edits are looked up by each row's key, only while there
        // are some.
        let key_at = match &rows.source {
            Source::Keyset(keyset) if !grid.edits.is_empty() => Some(&keyset.key_at),
            _ => None,
        };
        let pending: Hsla = rgb(palette.pending).into();
        let removed: Hsla = rgb(palette.removed).into();
        let changed: Hsla = rgb(palette.warning).into();
        let typing = grid.editing.as_ref().map(|editing| editing.at);
        // The header's quiet band.
        let mut quads = vec![fill(
            Bounds::new(bounds.origin, size(bounds.size.width, header_height)),
            rgb(palette.tree),
        )];
        let mut header = Vec::with_capacity(columns.len());
        let mut cells = Vec::with_capacity(columns.len() * usize::try_from(on_screen).unwrap_or(0));
        let mut picked_ring = None;
        let mut numbers = Vec::new();

        for &(index, left, width) in &columns {
            let Some(column) = rows.columns.get(index) else {
                continue;
            };
            let room = rooms.get(index).copied().unwrap_or(0);
            // An order's arrow takes the type's room where there isn't more:
            // no column moves as it is put in order.
            let arrow = grid.sorted_by(index);
            let arrow = arrow.map(|descending| if descending { " ↓" } else { " ↑" });
            let room = room.saturating_sub(arrow.map_or(0, |_| 2));
            let name = fit(&column.name, room);
            // Column names are the interface's words, not data. The type
            // follows, quieter, where there is room for all of it.
            let named = styled_run(name.len(), text, font(ty::UI), ty::MEDIUM);
            let (mut words, mut runs) = if heading(column) <= room {
                let typed =
                    styled_run(column.type_name.len() + 1, muted, font(ty::UI), ty::REGULAR);
                (format!("{name} {}", column.type_name), vec![named, typed])
            } else {
                (name.to_string(), vec![named])
            };
            if let Some(arrow) = arrow {
                words.push_str(arrow);
                runs.push(styled_run(arrow.len(), ring, font(ty::UI), ty::MEDIUM));
            }
            let words = SharedString::from(words);
            let shaped = text_system.shape_line(words, font_size, &runs, None);
            let x = body.origin.x + left - scroll.x;
            // A numeric column's name sits over its right-aligned numbers.
            let name_x = if column.numeric && !coded(grid, index) {
                x + width - px(PAD) - shaped.width
            } else {
                x + px(PAD)
            };
            header.push((
                point(name_x, bounds.origin.y + (header_height - row_height) / 2.),
                shaped,
            ));
        }
        quads.push(fill(
            Bounds::new(
                point(bounds.origin.x, body.origin.y - px(1.)),
                size(bounds.size.width, px(1.)),
            ),
            edge,
        ));

        // The grid closes at its last column and its last row.
        let across = (gutter + content_width - scroll.x).min(bounds.size.width);
        let rows_end = body.origin.y
            + row_height * px_of(usize::try_from(visible.end).unwrap_or(usize::MAX))
            - scroll.y;

        for row in visible.clone() {
            let top = body.origin.y
                + row_height * px_of(usize::try_from(row).unwrap_or(usize::MAX))
                - scroll.y;
            let held = rows.pages.row(row);
            // A hairline under each row, as far as the columns go.
            quads.push(fill(
                Bounds::new(
                    point(bounds.origin.x, top + row_height - px(1.)),
                    size(across, px(1.)),
                ),
                line,
            ));
            let key: Option<Vec<&str>> = match (key_at, held) {
                (Some(key_at), Some((page, within))) => key_at
                    .iter()
                    .map(|&column| match page.cell(within, column)? {
                        Cell::Text { text, cut: false } => Some(text),
                        Cell::Text { cut: true, .. } | Cell::Null => None,
                    })
                    .collect(),
                _ => None,
            };
            let deleted = key.as_deref().is_some_and(|key| grid.edits.deleted(key));
            if deleted {
                quads.push(fill(
                    Bounds::new(
                        point(bounds.origin.x, top),
                        size(bounds.size.width, row_height),
                    ),
                    removed,
                ));
            } else if let Some(key) = key.as_deref() {
                for &(index, left, width) in &columns {
                    let edited = rows
                        .columns
                        .get(index)
                        .is_some_and(|c| grid.edits.value(key, &c.name).is_some());
                    if edited {
                        let cell = Bounds::new(
                            point(body.origin.x + left - scroll.x, top),
                            size(width, row_height),
                        );
                        quads.push(fill(in_view(cell, body), pending));
                    }
                }
            }
            let number = SharedString::from((row + 1).to_string());
            let digits = [styled_run(number.len(), muted, font(FAMILY), ty::REGULAR)];
            let shaped = text_system.shape_line(number, font_size, &digits, None);
            let at = bounds.origin.x + gutter - px(PAD) - shaped.width;
            numbers.push((point(at, top), shaped));
            if let Some(selection) = selection.filter(|s| s.rows().contains(&row)) {
                for &(index, left, width) in &columns {
                    let cell = At { row, column: index };
                    if !selection.contains(cell, column_count) {
                        continue;
                    }
                    let cell_bounds = Bounds::new(
                        point(body.origin.x + left - scroll.x, top),
                        size(width, row_height),
                    );
                    // Never over the row numbers, scrolled under them.
                    quads.push(fill(in_view(cell_bounds, body), chosen));
                    if focused && selection.head() == cell {
                        picked_ring = Some(quad(
                            cell_bounds,
                            px(2.),
                            gpui::transparent_black(),
                            px(1.5),
                            ring,
                            gpui::BorderStyle::Solid,
                        ));
                    }
                }
            }
            for &(index, left, width) in &columns {
                let Some((page, within)) = held else {
                    continue;
                };
                let room = rooms.get(index).copied().unwrap_or(0);
                // NULL is not a value: muted and in italics, so it never
                // reads as the text 'NULL'.
                let linked = links.get(index).copied().unwrap_or(false);
                // The cell being typed into shows only the field over it.
                if typing == Some(At { row, column: index }) {
                    continue;
                }
                let new_value = key.as_deref().and_then(|key| {
                    let name = &rows.columns.get(index)?.name;
                    grid.edits.value(key, name)
                });
                let shown = match new_value {
                    Some(Some(text)) => Some(Cell::Text { text, cut: false }),
                    Some(None) => Some(Cell::Null),
                    None => page.cell(within, index),
                };
                let (value, color, face) = match shown {
                    Some(Cell::Text { text: value, .. }) => (
                        rows.columns
                            .get(index)
                            .filter(|_| !matches!(rows.source, Source::Keyset(_)))
                            .and_then(|column| figure(column, value))
                            .map_or_else(|| fit(value, room), |shown| fit(&shown, room)),
                        if linked { ring } else { text },
                        font(FAMILY),
                    ),
                    Some(Cell::Null) => (
                        SharedString::new_static("NULL"),
                        muted,
                        font(FAMILY).italic(),
                    ),
                    None => continue,
                };
                if value.is_empty() {
                    continue;
                }
                let color = if deleted {
                    muted
                } else if new_value.is_some() {
                    changed
                } else {
                    color
                };
                let mut cell_run = styled_run(value.len(), color, face, ty::REGULAR);
                if deleted {
                    cell_run.strikethrough = Some(gpui::StrikethroughStyle {
                        thickness: px(1.),
                        color: Some(muted),
                    });
                }
                if linked && color == ring {
                    cell_run.underline = Some(gpui::UnderlineStyle {
                        thickness: px(1.),
                        color: Some(ring),
                        wavy: false,
                    });
                }
                // A code's name follows it, quieter, where there is room.
                let called = match shown {
                    Some(Cell::Text { text, cut: false }) => {
                        grid.told_of(index).and_then(|told| told.called(text))
                    }
                    _ => None,
                };
                let left_over = room.saturating_sub(value.chars().count() + 1);
                // Whole or not at all: a name cut short says little.
                let called = called.filter(|called| called.chars().count() <= left_over);
                let (value, runs) = match called {
                    Some(called) => {
                        let word = styled_run(called.len() + 1, muted, font(ty::UI), ty::REGULAR);
                        (
                            SharedString::from(format!("{value} {called}")),
                            vec![cell_run, word],
                        )
                    }
                    None => (value, vec![cell_run]),
                };
                let shaped = text_system.shape_line(value, font_size, &runs, None);
                let x = body.origin.x + left - scroll.x;
                let numeric = rows.columns.get(index).is_some_and(|c| c.numeric);
                let at = if numeric && !coded(grid, index) {
                    x + width - px(PAD) - shaped.width
                } else {
                    x + px(PAD)
                };
                cells.push((point(at, top), shaped));
            }
        }

        quads.push(fill(
            Bounds::new(
                point(body.origin.x - px(1.), bounds.origin.y),
                size(px(1.), rows_end - bounds.origin.y),
            ),
            edge,
        ));
        // Over the tints, so a selected cell keeps its edges; under the
        // text and the gutter's own line.
        quads.extend(columns.iter().filter_map(|&(_, left, width)| {
            let x = body.origin.x + left + width - scroll.x - px(1.);
            (x >= body.origin.x).then(|| {
                fill(
                    Bounds::new(
                        point(x, bounds.origin.y),
                        size(px(1.), rows_end - bounds.origin.y),
                    ),
                    line,
                )
            })
        }));

        let bars = bars(body, metrics.most(extent), scroll);
        let thumb: Hsla = rgb(palette.strong).into();
        let thumbs = bars
            .iter()
            .flatten()
            .map(|bar| {
                quad(
                    bar.thumb,
                    px(SCROLL_THUMB / 2.),
                    thumb,
                    px(0.),
                    gpui::transparent_black(),
                    gpui::BorderStyle::Solid,
                )
            })
            .collect();
        let layout = Layout {
            body,
            widths,
            row_height,
            bars,
        };
        // Headings are pressed for the rows in their order.
        let pressed = {
            let strip = Bounds::new(
                point(body.origin.x, bounds.origin.y),
                size(
                    (content_width - scroll.x).min(body.size.width),
                    header_height,
                ),
            );
            window.insert_hitbox(strip, HitboxBehavior::Normal)
        };
        self.view.update(cx, |grid, cx| {
            if let State::Rows(rows) = &mut grid.state {
                rows.scroll = scroll;
                rows.layout = Some(layout);
            }
            grid.seen(visible, metrics, cx);
            grid.dev_peek(cx);
            grid.dev_edit(cx);
        });

        Some(Frame {
            started,
            quads,
            header,
            cells,
            body,
            header_strip: Bounds::new(
                point(body.origin.x, bounds.origin.y),
                size(body.size.width, header_height),
            ),
            pressed,
            numbers,
            picked_ring,
            gutter_strip: Bounds::new(
                point(bounds.origin.x, body.origin.y),
                size(gutter, body.size.height),
            ),
            row_height,
            thumbs,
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
        let row_height = frame.row_height;
        window.set_cursor_style(CursorStyle::PointingHand, &frame.pressed);
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for quad in frame.quads {
                window.paint_quad(quad);
            }
            // A glyph that fails to rasterise leaves one cell blank; the rest draws.
            window.with_content_mask(Some(ContentMask { bounds: frame.body }), |window| {
                if let Some(ring) = frame.picked_ring {
                    window.paint_quad(ring);
                }
                for (origin, line) in &frame.cells {
                    line.paint(*origin, row_height, gpui::TextAlign::Left, None, window, cx)
                        .ok();
                }
            });
            window.with_content_mask(
                Some(ContentMask {
                    bounds: frame.gutter_strip,
                }),
                |window| {
                    for (origin, line) in &frame.numbers {
                        line.paint(*origin, row_height, gpui::TextAlign::Left, None, window, cx)
                            .ok();
                    }
                },
            );
            window.with_content_mask(
                Some(ContentMask {
                    bounds: frame.header_strip,
                }),
                |window| {
                    for (origin, line) in &frame.header {
                        line.paint(*origin, row_height, gpui::TextAlign::Left, None, window, cx)
                            .ok();
                    }
                },
            );
            for thumb in frame.thumbs {
                window.paint_quad(thumb);
            }
        });
        // A thumb being dragged follows the pointer anywhere in the
        // window, not only over the grid, until the button comes up.
        let dragging =
            matches!(&self.view.read(cx).state, State::Rows(rows) if rows.thumb_drag.is_some());
        if dragging {
            // Each listener keeps a handle to the grid (a pointer, not its data).
            let moved = self.view.clone();
            window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, _, cx| {
                if phase == gpui::DispatchPhase::Capture {
                    moved.update(cx, |grid, cx| grid.thumb_moved(event, cx));
                }
            });
            let released = self.view.clone();
            window.on_mouse_event(move |_: &gpui::MouseUpEvent, phase, _, cx| {
                if phase == gpui::DispatchPhase::Capture {
                    released.update(cx, |grid, cx| {
                        if let State::Rows(rows) = &mut grid.state {
                            rows.thumb_drag = None;
                            cx.notify();
                        }
                    });
                }
            });
        }
        let took = frame.started.elapsed();
        let bench = self.view.update(cx, |grid, cx| grid.bench_step(took, cx));
        if bench {
            window.request_animation_frame();
        }
    }
}

impl ResultGrid {
    /// One frame of the bench: record, move, and at the end report and quit.
    /// Returns whether to keep drawing frames.
    fn bench_step(&mut self, took: Duration, cx: &mut gpui::Context<Self>) -> bool {
        let State::Rows(rows) = &mut self.state else {
            return false;
        };
        let (Some(bench), Some(metrics)) = (rows.bench.as_mut(), rows.metrics) else {
            return false;
        };
        if rows.counting.is_some() {
            // Frames start once the count is in; until then, just keep drawing.
            return true;
        }
        bench.frames.push(took);
        bench.frame += 1;
        let first_frame = bench.frame == 1;
        let extent = rows.pages.extent();
        let next = match bench.frame {
            // Smooth scrolling down, three rows a frame.
            0..300 => point(rows.scroll.x, rows.scroll.y + metrics.row_height * 3.),
            // Jumps anywhere in what is known of the result.
            300..600 => {
                bench.jumps = bench
                    .jumps
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                let row = (bench.jumps >> 33) % extent.max(1);
                point(
                    rows.scroll.x,
                    metrics.row_height * px_of(usize::try_from(row).unwrap_or(0)),
                )
            }
            // Sideways across the columns.
            _ => point(rows.scroll.x + px(24.), rows.scroll.y),
        };
        rows.scroll = metrics.clamp(next, extent);
        cx.notify();
        if first_frame {
            // Count first, so the jumps reach the whole result.
            bench.counted = Some(Instant::now());
            self.count(cx);
            return true;
        }
        if bench.frame < BENCH_FRAMES {
            return true;
        }
        let mut frames = std::mem::take(&mut bench.frames);
        frames.sort_unstable();
        let at = |q: usize| {
            frames
                .get(frames.len() * q / 100)
                .copied()
                .unwrap_or_default()
        };
        let mut fetches = std::mem::take(&mut bench.fetch_times);
        fetches.sort_unstable();
        let fetch_at = |q: usize| {
            fetches
                .get(fetches.len() * q / 100)
                .copied()
                .unwrap_or_default()
        };
        let rss = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &std::process::id().to_string()])
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map_or_else(|| "?".into(), |s| s.trim().to_owned());
        let report = format!(
            "bench: {} rows, first page {} ms, counted in {:?}; {} frames, layout p50 {:?} p95 {:?} max {:?}; {} fetches (p50 {:?}, max {:?}); {} pages held, {} KiB; rss {rss} KiB\n",
            rows.pages
                .len()
                .map_or_else(|| "?".into(), |n| n.to_string()),
            rows.took.as_millis(),
            bench.count_took.unwrap_or_default(),
            frames.len(),
            at(50),
            at(95),
            frames.last().copied().unwrap_or_default(),
            rows.fetches,
            fetch_at(50),
            fetches.last().copied().unwrap_or_default(),
            rows.pages.held(),
            rows.pages.weight() / 1024,
        );
        // The bench's report is its output; a closed stdout loses nothing else.
        std::io::Write::write_all(&mut std::io::stdout(), report.as_bytes()).ok();
        cx.quit();
        false
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Bounds, point, px, size};
    use sequelizer_engine::result::ResultColumn;

    use super::{figure, fit, in_view};

    #[test]
    fn a_tint_stays_off_the_row_numbers() {
        let at =
            |x: f32, y: f32, w: f32, h: f32| Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
        let body = at(40., 30., 200., 100.);
        // Scrolled halfway under the numbers, and under the header.
        assert_eq!(
            in_view(at(-60., 50., 150., 22.), body),
            at(40., 50., 50., 22.)
        );
        assert_eq!(
            in_view(at(60., 20., 50., 22.), body),
            at(60., 30., 50., 12.)
        );
    }

    #[test]
    fn the_gutter_is_sized_for_the_largest_row_number() {
        assert_eq!(super::digits(0), 3);
        assert_eq!(super::digits(999), 3);
        assert_eq!(super::digits(1_000), 4);
        assert_eq!(super::digits(48_210_000), 8);
    }

    #[test]
    fn a_name_measured_at_its_own_length_is_shown_whole() {
        // Room used to be worked back from pixels and lost a character to
        // rounding, so "nothing" in a column sized for it read "nothi…".
        assert_eq!(
            fit("nothing", "nothing".chars().count()).as_ref(),
            "nothing"
        );
        assert_eq!(fit("nothing", 6).as_ref(), "nothi…");
        assert_eq!(fit("two\nlines", 20).as_ref(), "two…");
    }

    #[test]
    fn only_a_figure_the_query_worked_out_has_its_thousands_separated() {
        let column = |name: &str, from| ResultColumn {
            name: name.into(),
            type_name: "int8".into(),
            numeric: true,
            from,
        };
        let shown = |column, text| figure(&column, text);
        assert_eq!(
            shown(column("flights", None), "58665").as_deref(),
            Some("58,665")
        );
        assert_eq!(shown(column("year", None), "2013"), None);
        assert_eq!(shown(column("flight", Some((1, 1))), "1545"), None);
    }
}

#[cfg(test)]
mod bar_tests {
    use gpui::{Bounds, point, px, size};

    use super::{Axis, bars};

    /// A body 400 high showing a tenth of the rows: the thumb is a tenth
    /// of the track, at the scroll's share of the way down, and dragging
    /// its start to the track's end scrolls to the last rows.
    #[test]
    fn the_thumb_says_how_much_there_is_and_where_the_view_is() {
        let body = Bounds::new(point(px(100.), px(50.)), size(px(600.), px(400.)));
        let [down, across] = bars(body, point(px(0.), px(3600.)), point(px(0.), px(1800.)));
        assert!(across.is_none());
        let bar = down.unwrap();
        assert_eq!(bar.axis, Axis::Down);
        assert_eq!(bar.thumb.size.height, px(40.));
        assert_eq!(bar.thumb.origin.y, px(50. + 180.));
        assert_eq!(bar.track.origin.x, px(700. - 12.));
        assert_eq!(bar.scroll_at(px(50. + 360.)), px(3600.));
        assert_eq!(bar.scroll_at(px(0.)), px(0.));
        // Millions of rows: the thumb stays long enough to take.
        let [down, _] = bars(body, point(px(0.), px(9e7)), point(px(0.), px(0.)));
        assert_eq!(down.unwrap().thumb.size.height, px(28.));
        // Wide and long: each bar leaves the corner to the other.
        let [down, across] = bars(body, point(px(300.), px(3600.)), point(px(0.), px(0.)));
        assert_eq!(down.unwrap().track.size.height, px(388.));
        assert_eq!(across.unwrap().track.size.width, px(588.));
        // Everything fits: no bars.
        assert_eq!(
            bars(body, point(px(0.), px(0.)), point(px(0.), px(0.))),
            [None, None]
        );
    }
}
