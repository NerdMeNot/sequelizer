//! A table and its neighbours, as a small map: the tables pointing here
//! at the left, this one in the middle, the ones it points to at the
//! right, so every line runs the way its key points. A card says which
//! column joins it; resting on one lights its line and lets the rest step
//! back; pressing it opens that table. Drawn after doze's map.

use gpui::{
    AnyElement, Context, Hsla, IntoElement, ParentElement, PathBuilder, Pixels, Point, Styled,
    Window, canvas, div, point, prelude::*, px, rgb,
};
use sequelizer_context::{Catalog, Name};
use sequelizer_engine::{Reference, TableDetails};

use super::{TableEvent, TableView};
use crate::assets::Icon;
use crate::shell::flat::nothing;
use crate::theme::Palette;
use crate::theme::size::{PAGE, RADIUS_LARGE, S1, S2, S3, S4, S6, TIGHT};
use crate::theme::ty::Type as _;
use crate::ui::{Button, button_shadow, tip};
use crate::units;

/// A card, and the room between cards and between the three columns.
const WIDTH: f32 = 236.;
const HEIGHT: f32 = 62.;
const BETWEEN: f32 = 14.;
const ACROSS: f32 = 92.;
/// The heading over each side.
const HEADING: f32 = 26.;
/// This table's card stays within sight however many point to it.
const DEEPEST: f32 = 200.;
/// A line's width, how round it turns, its head, and the head's distance
/// from the card it points to.
const LINE: f32 = 1.4;
const TURN: f32 = 12.;
const HEAD: f32 = 7.;
const SHORT: f32 = 3.;

/// Which neighbour: the side it is on, and where down that side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Over {
    PointsHere(usize),
    PointedTo(usize),
}

/// A table at the other end, with every key that joins the two.
#[derive(Debug, PartialEq)]
struct Neighbour<'a> {
    schema: &'a str,
    name: &'a str,
    /// The columns holding each key: its own for one pointing here, this
    /// table's for one pointed to.
    keys: Vec<&'a [Box<str>]>,
    /// Every key has an index on the side that holds it.
    indexed: bool,
}

/// The tables at the other end of `references`, each once, in order.
fn neighbours<'a>(
    references: &'a [Reference],
    here: (&str, &str),
    holds: impl Fn(&'a Reference) -> &'a [Box<str>],
) -> Vec<Neighbour<'a>> {
    let mut found: Vec<Neighbour<'a>> = Vec::new();
    for reference in references {
        let other = (&*reference.other_schema, &*reference.other_name);
        // Its own keys are on its own card.
        if other == here {
            continue;
        }
        match found.iter_mut().find(|n| (n.schema, n.name) == other) {
            Some(known) => {
                known.keys.push(holds(reference));
                known.indexed &= reference.indexed;
            }
            None => found.push(Neighbour {
                schema: other.0,
                name: other.1,
                keys: vec![holds(reference)],
                indexed: reference.indexed,
            }),
        }
    }
    found
}

/// Where everything goes: each side's cards by their top, and this
/// table's.
#[derive(Debug, PartialEq)]
struct Places {
    left: Vec<f32>,
    right: Vec<f32>,
    here: f32,
    height: f32,
}

impl Places {
    fn of(left: usize, right: usize) -> Self {
        let tall = |cards: usize| {
            let cards = units::px_of(cards);
            (cards * (HEIGHT + BETWEEN) - BETWEEN).max(HEIGHT)
        };
        let most = tall(left).max(tall(right));
        let here = ((most - HEIGHT) / 2.).min(DEEPEST);
        // Each side is centred on this table, and never starts above it all.
        let tops = |cards: usize| {
            let first = (here + (HEIGHT - tall(cards)) / 2.).max(0.);
            (0..cards)
                .map(|at| HEADING + first + units::px_of(at) * (HEIGHT + BETWEEN))
                .collect()
        };
        Self {
            left: tops(left),
            right: tops(right),
            here: HEADING + here,
            height: HEADING + most,
        }
    }

    /// The line of the neighbour at `over`: from the card holding the key
    /// to the one it points to.
    fn line(&self, over: Over, columns: &Columns) -> Option<[Point<f32>; 2]> {
        let middle = |top: f32| top + HEIGHT / 2.;
        let here = middle(self.here);
        Some(match over {
            Over::PointsHere(at) => [
                point(columns.left + WIDTH, middle(*self.left.get(at)?)),
                point(columns.here, here),
            ],
            Over::PointedTo(at) => [
                point(columns.here + WIDTH, here),
                point(columns.right, middle(*self.right.get(at)?)),
            ],
        })
    }
}

/// Where each column starts: a side with no card takes no room.
struct Columns {
    left: f32,
    here: f32,
    right: f32,
    width: f32,
}

impl Columns {
    fn of(left: bool, right: bool) -> Self {
        let here = if left { WIDTH + ACROSS } else { 0. };
        let right_at = here + WIDTH + ACROSS;
        Self {
            left: 0.,
            here,
            right: right_at,
            width: if right {
                right_at + WIDTH
            } else {
                here + WIDTH
            },
        }
    }
}

/// Draws a line from one card to the next, turning halfway with round
/// corners, and its head where it arrives.
fn draw(
    [from, to]: [Point<f32>; 2],
    origin: Point<Pixels>,
    color: Hsla,
    width: f32,
    window: &mut Window,
) {
    let at = |x: f32, y: f32| origin + point(px(x), px(y));
    let tip = to.x - SHORT;
    let end = tip - HEAD;
    let down = to.y - from.y;
    let half = f32::midpoint(from.x, end);
    let turn = TURN.min(down.abs() / 2.);
    let mut line = PathBuilder::stroke(px(width));
    line.move_to(at(from.x, from.y));
    if turn > 0.5 {
        let way = turn * down.signum();
        line.line_to(at(half - turn, from.y));
        line.curve_to(at(half, from.y + way), at(half, from.y));
        line.line_to(at(half, to.y - way));
        line.curve_to(at(half + turn, to.y), at(half, to.y));
    }
    line.line_to(at(end, to.y));
    let mut head = PathBuilder::fill();
    head.add_polygon(
        &[
            at(tip, to.y),
            at(end, to.y - HEAD / 2.),
            at(end, to.y + HEAD / 2.),
        ],
        true,
    );
    for path in [line.build(), head.build()].into_iter().flatten() {
        window.paint_path(path, color);
    }
}

/// A key's columns, as a chip.
fn chip(columns: &[Box<str>], lit: bool, palette: &Palette) -> impl IntoElement + use<> {
    let (fill, ink) = if lit {
        (palette.chip, palette.chip_text)
    } else {
        (palette.stripe, palette.muted)
    };
    div()
        .flex_none()
        .px(px(S2))
        .py(px(1.))
        .rounded_full()
        .bg(rgb(fill))
        .mono()
        .caption()
        .text_color(rgb(ink))
        .child(columns.join(", "))
}

impl TableView {
    /// A card's frame: the same for every table.
    fn relation_card(lit: bool, palette: &Palette) -> gpui::Div {
        div()
            .absolute()
            .w(px(WIDTH))
            .h(px(HEIGHT))
            .px(px(S3))
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(TIGHT))
            .rounded(px(RADIUS_LARGE))
            .bg(rgb(palette.raised))
            .border_1()
            .border_color(rgb(if lit { palette.accent } else { palette.border }))
            .shadow(button_shadow(palette))
    }

    /// A table's name, and how many rows it has.
    fn relation_head(name: String, rows: Option<u64>, palette: &Palette) -> gpui::Div {
        div()
            .flex()
            .items_center()
            .gap(px(S2))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .mono()
                    .semibold()
                    .text_color(rgb(palette.work_text))
                    .child(name),
            )
            .children(rows.map(|rows| {
                div()
                    .flex_none()
                    .caption()
                    .tabular()
                    .text_color(rgb(palette.muted))
                    .child(units::compact(rows))
            }))
    }

    fn neighbour(
        &self,
        (neighbour, over): (&Neighbour<'_>, Over),
        (x, y): (f32, f32),
        rows: Option<u64>,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let lit = self.over == Some(over);
        let faded = self.over.is_some() && !lit;
        let name = if *neighbour.schema == *self.schema {
            neighbour.name.to_owned()
        } else {
            format!("{}.{}", neighbour.schema, neighbour.name)
        };
        // The press's own copy of where to go.
        let open = TableEvent::Open {
            schema: neighbour.schema.into(),
            name: neighbour.name.into(),
        };
        let selector = format!("relation-{}", neighbour.name);
        let chips = neighbour
            .keys
            .iter()
            .map(|columns| chip(columns, lit, palette));
        Self::relation_card(lit, palette)
            .left(px(x))
            .top(px(y))
            .when(faded, |d| d.opacity(0.45))
            .id(match over {
                Over::PointsHere(at) => ("points-here", at),
                Over::PointedTo(at) => ("pointed-to", at),
            })
            .debug_selector(move || selector)
            .cursor_pointer()
            .on_hover(cx.listener(move |view, inside: &bool, _, cx| {
                // Leaving one card for the next may be heard after
                // arriving there: only the card left lets go.
                let now = if *inside {
                    Some(over)
                } else {
                    view.over.filter(|was| *was != over)
                };
                if view.over != now {
                    view.over = now;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(open.clone())))
            .child(Self::relation_head(name, rows, palette))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S1))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .gap(px(S1))
                            .overflow_hidden()
                            .children(chips),
                    )
                    .when(!neighbour.indexed, |d| {
                        d.child(
                            div()
                                .id("no-index")
                                .flex_none()
                                .caption()
                                .text_color(rgb(palette.warning))
                                .child("no index")
                                .tooltip(tip(
                                    "Deleting from the table it points to reads this key’s \
                                     whole table each time",
                                    None,
                                )),
                        )
                    }),
            )
            .into_any_element()
    }

    /// This table's own card, with the keys that point back to itself.
    fn relation_here(&self, details: &TableDetails, palette: &Palette) -> gpui::Div {
        let own = details
            .points_to
            .iter()
            .filter(|r| *r.other_schema == *self.schema && *r.other_name == *self.name)
            .map(|r| chip(&r.columns, false, palette))
            .collect::<Vec<_>>();
        let said = if own.is_empty() {
            "This table"
        } else {
            "to itself"
        };
        Self::relation_card(true, palette)
            .child(Self::relation_head(
                self.name.to_string(),
                details.about.rows,
                palette,
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S1))
                    .overflow_hidden()
                    .children(own)
                    .child(div().caption().text_color(rgb(palette.muted)).child(said)),
            )
    }

    /// Every neighbour's line, behind the cards.
    fn relation_lines(
        &self,
        places: &Places,
        columns: &Columns,
        palette: &Palette,
    ) -> impl IntoElement + use<> {
        let sides = (0..places.left.len())
            .map(Over::PointsHere)
            .chain((0..places.right.len()).map(Over::PointedTo));
        let mut lines: Vec<_> = sides
            .filter_map(|over| {
                let lit = self.over.map(|now| now == over);
                Some((places.line(over, columns)?, lit))
            })
            .collect();
        // The one lit is drawn last, over the others where they share a way.
        lines.sort_by_key(|(_, lit)| *lit == Some(true));
        let (rest, quiet, strong) = (palette.quiet_ink, palette.border, palette.accent);
        canvas(
            |_, _, _| {},
            move |bounds, (), window, _| {
                for (line, lit) in lines {
                    let (color, width) = match lit {
                        None => (rest, LINE),
                        Some(false) => (quiet, LINE),
                        Some(true) => (strong, LINE + 0.4),
                    };
                    draw(line, bounds.origin, rgb(color).into(), width, window);
                }
            },
        )
        .absolute()
        .size_full()
    }

    /// The map, or that the table stands alone.
    pub(super) fn relations(
        &self,
        details: &TableDetails,
        catalog: Option<&Catalog>,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let here = (&*self.schema, &*self.name);
        let left = neighbours(&details.pointed_from, here, |r| &r.other_columns);
        let right = neighbours(&details.points_to, here, |r| &r.columns);
        if left.is_empty() && right.is_empty() && details.points_to.is_empty() {
            return div()
                .px(px(PAGE))
                .child(nothing(
                    format!("{} stands alone", self.name),
                    "No key points from it to another table, and none points to it.",
                    palette,
                ))
                .into_any_element();
        }
        let places = Places::of(left.len(), right.len());
        let columns = Columns::of(!left.is_empty(), !right.is_empty());
        let rows = |neighbour: &Neighbour<'_>| {
            catalog?
                .get(&Name::new(neighbour.schema, neighbour.name))?
                .row_estimate
        };
        let drawn = self.relation_lines(&places, &columns, palette);
        let heading = |x: f32, top: Option<&f32>, words: &'static str| {
            top.map(|top| {
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(top - HEADING))
                    .caption()
                    .medium()
                    .text_color(rgb(palette.muted))
                    .child(words)
            })
        };
        let cards = left
            .iter()
            .zip(&places.left)
            .enumerate()
            .map(|(at, (n, top))| (n, Over::PointsHere(at), columns.left, *top))
            .chain(
                right
                    .iter()
                    .zip(&places.right)
                    .enumerate()
                    .map(|(at, (n, top))| (n, Over::PointedTo(at), columns.right, *top)),
            )
            .map(|(n, over, x, top)| self.neighbour((n, over), (x, top), rows(n), palette, cx));
        let map = div()
            .relative()
            .flex_none()
            .w(px(columns.width))
            .h(px(places.height))
            .child(drawn)
            .children(heading(columns.left, places.left.first(), "Points here"))
            .children(heading(columns.right, places.right.first(), "It points to"))
            .child(
                self.relation_here(details, palette)
                    .left(px(columns.here))
                    .top(px(places.here)),
            )
            .children(cards);
        let whole = Button::new("relations-whole", "Whole diagram")
            .icon(Icon::Steps)
            .render(palette)
            .debug_selector(|| "relations-whole".to_owned())
            .tooltip(tip("Every table of the schema, and the keys between", None))
            .on_click(cx.listener(|view, _, _, cx| {
                // The event's own copies.
                cx.emit(TableEvent::Diagram {
                    schema: (&*view.schema).into(),
                    name: (&*view.name).into(),
                });
            }));
        let map = div()
            .id("relations")
            .size_full()
            .overflow_scroll()
            .bg(rgb(palette.page))
            .child(
                // Centred while there is room; else it scrolls from its start.
                div()
                    .min_w_full()
                    .min_h_full()
                    .w(px(columns.width + 2. * S6))
                    .p(px(S6))
                    .pb(px(S6 + S4))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(map),
            );
        div()
            .flex_1()
            .min_h_0()
            .relative()
            .child(map)
            .child(div().absolute().right(px(S4)).bottom(px(S4)).child(whole))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{BETWEEN, Columns, HEADING, HEIGHT, Neighbour, Over, Places, WIDTH, neighbours};
    use sequelizer_engine::Reference;

    fn reference(name: &str, column: &str, indexed: bool) -> Reference {
        Reference {
            constraint: "fk".into(),
            table: name.into(),
            other_schema: "sales".into(),
            other_name: name.into(),
            columns: vec![column.into()],
            other_columns: vec!["id".into()],
            indexed,
        }
    }

    #[test]
    fn two_keys_to_one_table_are_one_card_and_its_own_are_none() {
        let references = [
            reference("addresses", "ship_to", true),
            reference("orders", "copy_of", true),
            reference("addresses", "bill_to", false),
        ];
        let found = neighbours(&references, ("sales", "orders"), |r| &r.columns);
        let (ship, bill): ([Box<str>; 1], [Box<str>; 1]) = (["ship_to".into()], ["bill_to".into()]);
        assert_eq!(
            found,
            [Neighbour {
                schema: "sales",
                name: "addresses",
                keys: vec![&ship, &bill],
                indexed: false,
            }]
        );
    }

    #[test]
    fn a_lone_neighbour_is_level_with_the_table_so_its_line_is_straight() {
        let places = Places::of(3, 1);
        assert_eq!(places.right, [places.here]);
        assert_eq!(places.left.get(1), Some(&places.here));
        let line = places.line(Over::PointedTo(0), &Columns::of(true, true));
        assert!(line.is_some_and(|[from, to]| (from.y - to.y).abs() < f32::EPSILON));
    }

    #[test]
    fn the_table_stays_in_sight_when_dozens_point_to_it() {
        let places = Places::of(40, 2);
        assert!(places.here < 260., "{}", places.here);
        assert_eq!(places.left.first(), Some(&HEADING));
        let last = places.left.last().copied().unwrap_or_default();
        assert!((last + HEIGHT - places.height).abs() < 0.5);
        assert!(
            places
                .left
                .windows(2)
                .all(|w| matches!(w, [a, b] if (b - a - HEIGHT - BETWEEN).abs() < 0.01))
        );
    }

    #[test]
    fn a_side_with_no_card_takes_no_room() {
        assert!((Columns::of(false, false).width - WIDTH).abs() < f32::EPSILON);
        assert!(Columns::of(false, true).width < Columns::of(true, true).width);
    }
}
