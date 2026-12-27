//! The diagram drawn: its head, the cards in view and the lines between
//! them, and how near it is seen.

use std::collections::BTreeSet;

use gpui::{
    AnyElement, Bounds, Context, Div, Focusable, Hsla, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, PathBuilder, PinchEvent, Pixels, Point, Render,
    ScrollEvent, Stateful, Styled, Window, canvas, div, point, prelude::*, px, rgb,
};
use sequelizer_engine::diagram::entity::{FOOT, HEAD as NAME, ROW};
use sequelizer_engine::diagram::{Entity, Field, Key, Line, Lists, Spot};

use super::{AROUND, CONTEXT, DiagramView, Find, Further, Held, LetGo, Nearer, STEP, Whole};
use crate::assets::Icon;
use crate::theme::size::{CONTROL, HAIR, PAGE, RADIUS, RADIUS_LARGE, S1, S2, S3, S4, TIGHT};
use crate::theme::ty::{CAPTION, DATA, Type};
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, backdrop, button_shadow, menu_panel, menu_row, segmented, tip};
use crate::units;

/// The head over the drawing.
pub(super) const HEAD: f32 = 72.;
/// Seen from further than this, a card says only its table's name.
pub(super) const READ: f32 = 0.65;
const FINDER: f32 = 200.;
/// Drawn though this far out of view: the first frame only guesses how
/// large the drawing is.
const NEAR: f32 = 80.;
/// A line's width, and its head.
const LINE: f32 = 1.4;
const TIP: f32 = 7.;
/// What a card that isn't about the one picked steps back to.
const QUIET: f32 = 0.35;

/// How the drawing is seen just now: what every card and line is put by.
#[derive(Clone, Copy)]
struct Seen {
    zoom: f32,
    start: Point<f32>,
    /// What is in view, in the drawing's own places.
    from: Spot,
    to: Spot,
}

impl Seen {
    fn at(&self, spot: Spot) -> Point<Pixels> {
        point(
            px(self.start.x + spot.x * self.zoom),
            px(self.start.y + spot.y * self.zoom),
        )
    }

    /// Whether anything between the two corners is in view, or near it.
    fn has(&self, (left, top): (f32, f32), (right, low): (f32, f32)) -> bool {
        let near = NEAR / self.zoom;
        left <= self.to.x + near
            && right >= self.from.x - near
            && top <= self.to.y + near
            && low >= self.from.y - near
    }
}

/// How a line is drawn beside the others.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Weight {
    Quiet,
    Plain,
    Lit,
}

/// One line as it is painted.
struct Stroke {
    line: Line,
    weight: Weight,
    declared: bool,
}

/// What stands out: the tables beside the one picked, and the columns of
/// the keys that are lit.
#[derive(Default)]
struct Lit {
    near: BTreeSet<usize>,
    columns: BTreeSet<(usize, usize)>,
}

impl DiagramView {
    fn touches(key: &Key, at: Option<usize>) -> bool {
        at.is_some_and(|at| key.from == at || key.to == at)
    }

    fn lit(&self) -> Lit {
        let mut lit = Lit::default();
        lit.near.extend(self.picked);
        for key in &self.drawn.keys {
            if Self::touches(key, self.picked) {
                lit.near.extend([key.from, key.to]);
            }
            if Self::touches(key, self.picked) || Self::touches(key, self.over) {
                lit.columns.extend(key.column.map(|c| (key.from, c)));
                lit.columns.extend(key.target.map(|c| (key.to, c)));
            }
        }
        lit
    }

    fn seen_now(&self, window: &Window) -> Seen {
        let room = self.seen(window);
        let zoom = self.zoom_in(room);
        let start = self.start(room, zoom);
        let offset = self.scroll.offset();
        let from = |offset: Pixels, start: f32| (-f32::from(offset) - start) / zoom;
        let from = Spot {
            x: from(offset.x, start.x),
            y: from(offset.y, start.y),
        };
        Seen {
            zoom,
            start,
            from,
            to: Spot {
                x: from.x + f32::from(room.width) / zoom,
                y: from.y + f32::from(room.height) / zoom,
            },
        }
    }

    // ---- The head ----

    fn head(&self, window: &Window, palette: &Palette, cx: &Context<Self>) -> Div {
        let many = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
        let inside = self.drawn.entities.iter().filter(|e| !e.outside).count();
        let tables = units::count(many(inside), "table", "tables");
        let keys = units::count(many(self.drawn.keys.len()), "key", "keys");
        let under = match self.found(cx).len() {
            0 if self.find.read(cx).text().trim().is_empty() => format!("{tables}, {keys}"),
            0 => "No table is called that".to_owned(),
            n => units::count(many(n), "table found", "tables found"),
        };
        let picked = self
            .picked
            .and_then(|at| Some((at, self.drawn.entities.get(at)?)));
        let open = picked.map(|(at, entity)| {
            Button::new("diagram-open", format!("Open {}", entity.name))
                .icon(Icon::Table)
                .render(palette)
                .debug_selector(|| "diagram-open".to_owned())
                .on_click(cx.listener(move |view, _, _, cx| view.open(at, cx)))
        });
        div()
            .flex_none()
            .h(px(HEAD))
            .px(px(PAGE))
            .flex()
            .items_center()
            .gap(px(S2))
            .border_b_1()
            .border_color(rgb(palette.line))
            .bg(rgb(palette.work))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(HAIR))
                    .child(div().heading().truncate().child(self.schema_said(cx)))
                    .child(
                        div()
                            .body()
                            .truncate()
                            .text_color(rgb(palette.muted))
                            // A shared string is a cheap reference.
                            .child(self.said.clone().unwrap_or_else(|| under.into())),
                    ),
            )
            .children(open)
            // An entity handle is a cheap reference.
            .child(div().w(px(FINDER)).flex_none().child(self.find.clone()))
            .child(segmented(
                palette,
                "diagram-lists",
                [
                    (Lists::Keys, "Keys", None),
                    (Lists::All, "All columns", None),
                ],
                self.lists,
                cx,
                |view: &mut Self, lists, _, cx| view.list(lists, cx),
            ))
            .child(self.export_button(window, palette, cx))
    }

    /// The schema's name; "Diagram" where it only stands for the database.
    fn schema_said(&self, cx: &Context<Self>) -> String {
        let named = self
            .meaning
            .as_ref()
            .is_some_and(|(meaning, _)| meaning.read(cx).names_schemas());
        if named {
            self.schema.to_string()
        } else {
            "Diagram".to_owned()
        }
    }

    fn export_button(&self, window: &Window, palette: &Palette, cx: &Context<Self>) -> Div {
        let button = Button::new("diagram-export", "Export")
            .menu()
            .render(palette)
            .debug_selector(|| "diagram-export".to_owned())
            .on_click(cx.listener(|view, _, _, cx| {
                view.menu = !view.menu;
                cx.notify();
            }));
        let row = |id: &'static str, label: &'static str| {
            menu_row(id, label, None, true, palette).debug_selector(move || id.to_owned())
        };
        div().relative().child(button).when(self.menu, |d| {
            let panel = menu_panel(palette)
                .occlude()
                .child(
                    row("diagram-svg", "Save as SVG\u{2026}")
                        .on_click(cx.listener(|view, _, window, cx| view.save_svg(window, cx))),
                )
                .child(
                    row("diagram-mermaid", "Copy as Mermaid")
                        .on_click(cx.listener(|view, _, _, cx| view.copy_mermaid(cx))),
                );
            d.child(
                div().absolute().top(px(CONTROL + S1)).right_0().child(
                    gpui::deferred(gpui::anchored().anchor(gpui::Anchor::TopRight).child(panel))
                        .with_priority(1),
                ),
            )
            .child(backdrop(window, cx, |view: &mut Self, cx| {
                view.menu = false;
                cx.notify();
            }))
        })
    }

    // ---- The cards ----

    fn card(
        &self,
        (at, entity): (usize, &Entity),
        seen: &Seen,
        lit: &Lit,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        let card = self.drawn.card(at, &self.spots, self.lists)?;
        let (left, top) = (card.at.x, card.at.y);
        if !seen.has((left, top), (left + card.width, top + card.height)) {
            return None;
        }
        let zoom = seen.zoom;
        let picked = self.picked == Some(at);
        let strong = picked || self.over == Some(at);
        let quiet = self.picked.is_some() && !lit.near.contains(&at);
        let place = seen.at(card.at);
        let read = zoom >= READ;
        // The selector's own copy, only where tests look.
        let called = format!("diagram-{}", entity.called);
        Some(
            div()
                .id(("diagram-card", at))
                .debug_selector(move || called)
                .absolute()
                .left(place.x)
                .top(place.y)
                .w(px(card.width * zoom))
                .h(px(card.height * zoom))
                .overflow_hidden()
                .flex()
                .flex_col()
                .rounded(px(RADIUS_LARGE.min(RADIUS_LARGE * zoom)))
                .border_1()
                .border_color(rgb(if strong {
                    palette.accent
                } else {
                    palette.border
                }))
                .bg(rgb(if entity.outside {
                    palette.stripe
                } else {
                    palette.work
                }))
                .when(read && !entity.outside, |d| {
                    d.shadow(button_shadow(palette))
                })
                .cursor_pointer()
                .on_hover(cx.listener(move |view, inside: &bool, _, cx| {
                    // Leaving one may be heard after arriving at the next.
                    let now = if *inside {
                        Some(at)
                    } else {
                        view.over.filter(|was| *was != at)
                    };
                    if view.over != now && view.grab.is_none() {
                        view.over = now;
                        cx.notify();
                    }
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        view.focus.focus(window, cx);
                        view.take(Held::Card(at), event.position, cx);
                    }),
                )
                .child(Self::name(entity, zoom, quiet, palette))
                .when(read, |d| {
                    // Its ground stays whole, so no line shows through.
                    let faint = |d: Div| d.when(quiet, |d| d.opacity(QUIET));
                    let fields = entity.listed(self.lists).map(|(column, field)| {
                        let lit = lit.columns.contains(&(at, column));
                        faint(Self::field(field, lit, zoom, palette))
                    });
                    let rest = Self::rest(entity.left_out(self.lists), zoom, palette);
                    d.children(fields).children(rest.map(faint))
                }),
        )
    }

    fn name(entity: &Entity, zoom: f32, quiet: bool, palette: &Palette) -> Div {
        let read = zoom >= READ;
        // From afar the names stay as large as they can be read, alone in
        // the middle of their cards.
        let size = if read {
            DATA * zoom
        } else {
            CAPTION.min(NAME * zoom)
        };
        div()
            .flex_none()
            .when(quiet, |d| d.opacity(QUIET))
            .when(read, |d| d.h(px(NAME * zoom)))
            .when(!read, Styled::h_full)
            .px(px(S3 * zoom))
            .flex()
            .items_center()
            .gap(px(S2 * zoom))
            .mono()
            .scaled(size)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .semibold()
                    .text_color(rgb(if entity.outside {
                        palette.muted
                    } else {
                        palette.work_text
                    }))
                    .child(entity.called.to_string()),
            )
            .children(entity.rows.filter(|_| read).map(|rows| {
                div()
                    .flex_none()
                    .scaled(CAPTION * zoom)
                    .tabular()
                    .text_color(rgb(palette.muted))
                    .child(units::compact(rows))
            }))
    }

    fn field(field: &Field, lit: bool, zoom: f32, palette: &Palette) -> Div {
        let ink = if lit {
            palette.accent
        } else {
            palette.work_text
        };
        div()
            .flex_none()
            .h(px(ROW * zoom))
            .px(px(S3 * zoom))
            .flex()
            .items_center()
            .gap(px(S2 * zoom))
            .mono()
            .scaled(CAPTION * zoom)
            .child(
                div()
                    .flex_none()
                    .max_w_full()
                    .truncate()
                    .text_color(rgb(ink))
                    .when(lit, Type::semibold)
                    .child(field.name.to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_right()
                    .text_color(rgb(palette.muted))
                    .child(field.type_name.to_string()),
            )
    }

    /// How many columns a card leaves out.
    fn rest(left_out: usize, zoom: f32, palette: &Palette) -> Option<Div> {
        let words = units::count(
            u64::try_from(left_out).unwrap_or(u64::MAX),
            "more column",
            "more columns",
        );
        (left_out > 0).then(|| {
            div()
                .flex_none()
                .h(px(FOOT * zoom))
                .px(px(S3 * zoom))
                .flex()
                .items_center()
                .scaled(CAPTION * zoom)
                .text_color(rgb(palette.muted))
                .child(words)
        })
    }

    // ---- The lines ----

    fn lines(&self, seen: &Seen, palette: &Palette) -> impl IntoElement + use<> {
        let mut strokes: Vec<Stroke> = self
            .drawn
            .keys
            .iter()
            .filter_map(|key| {
                let line = self.drawn.line(key, &self.spots, self.lists)?;
                let xs = [line.from.x, line.from_bend.x, line.to_bend.x, line.to.x];
                let least = xs.into_iter().fold(f32::INFINITY, f32::min);
                let most = xs.into_iter().fold(f32::NEG_INFINITY, f32::max);
                let (top, low) = (line.from.y.min(line.to.y), line.from.y.max(line.to.y));
                if !seen.has((least, top - NAME), (most, low + NAME)) {
                    return None;
                }
                let lit = Self::touches(key, self.over) || Self::touches(key, self.picked);
                let weight = match (lit, self.picked) {
                    (true, _) => Weight::Lit,
                    (false, Some(_)) => Weight::Quiet,
                    (false, None) => Weight::Plain,
                };
                Some(Stroke {
                    line,
                    weight,
                    declared: key.declared,
                })
            })
            .collect();
        // Those lit over the others, where they share a way.
        strokes.sort_by_key(|stroke| stroke.weight);
        let seen = *seen;
        let (quiet, plain, lit) = (palette.border, palette.quiet_ink, palette.accent);
        canvas(
            |_, _, _| {},
            move |bounds, (), window, _| {
                for stroke in &strokes {
                    let ink = match stroke.weight {
                        Weight::Quiet => quiet,
                        Weight::Plain => plain,
                        Weight::Lit => lit,
                    };
                    paint(stroke, &seen, bounds, rgb(ink).into(), window);
                }
            },
        )
        .absolute()
        .size_full()
    }

    // ---- How near it is seen ----

    fn nearness(&self, zoom: f32, palette: &Palette, cx: &Context<Self>) -> Div {
        let step = |id: &'static str, sign: &'static str, said, keys, times: f32| {
            Button::new(id, sign)
                .kind(Kind::Quiet)
                .render(palette)
                .debug_selector(move || id.to_owned())
                .tooltip(tip(said, Some(keys)))
                .on_click(cx.listener(move |view, _, _, cx| view.zoom_by(times, None, cx)))
        };
        div()
            .absolute()
            .right(px(S4))
            .bottom(px(S4))
            .flex()
            .items_center()
            .gap(px(S1))
            .when(self.is_moved(), |d| {
                d.child(
                    Button::new("diagram-back", "Put back")
                        .render(palette)
                        .debug_selector(|| "diagram-back".to_owned())
                        .tooltip(tip("Every table you moved goes back to its place", None))
                        .on_click(cx.listener(|view, _, _, cx| view.put_back(cx))),
                )
            })
            .child(
                div()
                    .occlude()
                    .flex()
                    .items_center()
                    .rounded(px(RADIUS))
                    .border_1()
                    .border_color(rgb(palette.strong))
                    .bg(rgb(palette.work))
                    .child(step(
                        "diagram-further",
                        "\u{2212}",
                        "Further",
                        "\u{2318}\u{2212}",
                        1. / STEP,
                    ))
                    .child(
                        Button::new("diagram-whole", format!("{:.0}%", zoom * 100.))
                            .kind(Kind::Quiet)
                            .render(palette)
                            .debug_selector(|| "diagram-whole".to_owned())
                            .tabular()
                            .tooltip(tip("All of it", Some("\u{2318}0")))
                            .on_click(cx.listener(|view, _, _, cx| view.whole(cx))),
                    )
                    .child(step("diagram-nearer", "+", "Nearer", "\u{2318}+", STEP)),
            )
    }

    /// The drawing, scrolled both ways as a map is.
    fn ground(&self, seen: &Seen, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let (right, low) = self.drawn.extent(&self.spots, self.lists);
        let lit = self.lit();
        let cards = self
            .drawn
            .entities
            .iter()
            .enumerate()
            .filter_map(|entity| self.card(entity, seen, &lit, palette, cx));
        let held = self.grab.is_some_and(|grab| grab.what == Held::Ground);
        div()
            .id("diagram-ground")
            .debug_selector(|| "diagram-ground".to_owned())
            .size_full()
            .overflow_scroll()
            .track_scroll(&self.scroll)
            .when(held, gpui::Styled::cursor_grabbing)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, event: &MouseDownEvent, window, cx| {
                    view.focus.focus(window, cx);
                    view.take(Held::Ground, event.position, cx);
                }),
            )
            .child(
                div()
                    .relative()
                    .flex_none()
                    .min_w_full()
                    .min_h_full()
                    .w(px(right * seen.zoom + 2. * AROUND))
                    .h(px(low * seen.zoom + 2. * AROUND))
                    .on_scroll(cx.listener(|view, event: &ScrollEvent, window, cx| {
                        if event.modifiers.platform {
                            cx.stop_propagation();
                            let by = event.delta.pixel_delta(window.line_height()).y;
                            let times = (f32::from(by) / 200.).exp();
                            view.zoom_by(times, Some(event.position), cx);
                        }
                    }))
                    .child(self.lines(seen, palette))
                    .children(cards),
            )
            .into_any_element()
    }

    fn empty(palette: &Palette) -> AnyElement {
        div()
            .p(px(PAGE))
            .flex()
            .flex_col()
            .gap(px(TIGHT))
            .child(div().title().child("No tables here"))
            .child(
                div()
                    .body()
                    .text_color(rgb(palette.muted))
                    .child("A diagram shows a schema\u{2019}s tables and the keys between them."),
            )
            .into_any_element()
    }
}

fn paint(stroke: &Stroke, seen: &Seen, bounds: Bounds<Pixels>, ink: Hsla, window: &mut Window) {
    let at = |spot: Spot| bounds.origin + seen.at(spot);
    let Line {
        from,
        from_bend,
        to_bend,
        to,
    } = stroke.line;
    let tip = TIP * seen.zoom.max(0.6);
    // The head points the way the line arrives.
    let back = if to_bend.x < to.x { -tip } else { tip };
    let end = at(to);
    let neck = point(end.x + px(back), end.y);
    let width = if stroke.weight == Weight::Lit {
        LINE + 0.4
    } else {
        LINE * seen.zoom.clamp(0.6, 1.)
    };
    let mut line = PathBuilder::stroke(px(width));
    if !stroke.declared {
        line = line.dash_array(&[px(5.), px(4.)]);
    }
    line.move_to(at(from));
    line.cubic_bezier_to(neck, at(from_bend), at(to_bend));
    let mut head = PathBuilder::fill();
    let half = px(tip / 2.);
    head.add_polygon(
        &[
            end,
            point(neck.x, neck.y - half),
            point(neck.x, neck.y + half),
        ],
        true,
    );
    for path in [line.build(), head.build()].into_iter().flatten() {
        window.paint_path(path, ink);
    }
}

impl Render for DiagramView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        if std::mem::take(&mut self.centring) {
            self.centre(window);
        }
        let seen = self.seen_now(window);
        let bare = self.drawn.entities.is_empty();
        let drawing = if bare {
            Self::empty(palette)
        } else {
            self.ground(&seen, palette, cx)
        };
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|view, _: &LetGo, window, cx| view.let_go(window, cx)))
            .on_action(cx.listener(|view, _: &Find, window, cx| {
                view.find.read(cx).focus_handle(cx).focus(window, cx);
            }))
            .on_action(cx.listener(|view, _: &Nearer, _, cx| view.zoom_by(STEP, None, cx)))
            .on_action(cx.listener(|view, _: &Further, _, cx| view.zoom_by(1. / STEP, None, cx)))
            .on_action(cx.listener(|view, _: &Whole, _, cx| view.whole(cx)))
            .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, _, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    view.drag(event, cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, event: &MouseUpEvent, _, cx| {
                    view.put_down(event.click_count, cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, _: &MouseUpEvent, _, cx| view.put_down(1, cx)),
            )
            .on_pinch(cx.listener(|view, event: &PinchEvent, _, cx| {
                view.zoom_by(1. + event.delta, Some(event.position), cx);
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.page))
            .text_color(rgb(palette.work_text))
            .child(self.head(window, palette, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(drawing)
                    .when(!bare, |d| d.child(self.nearness(seen.zoom, palette, cx))),
            )
    }
}
