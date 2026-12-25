use super::grid::{COLUMNS, Placed, Spot, Way, foot, free, place, settle, stepped, stretched};
use super::*;

/// The Returns board: two figures, two charts, a table across.
fn returns() -> Vec<Placed> {
    vec![
        (1, Spot::new(0, 0, 6, 2)),
        (2, Spot::new(6, 0, 6, 2)),
        (3, Spot::new(0, 2, 6, 5)),
        (4, Spot::new(6, 2, 6, 5)),
        (5, Spot::new(0, 7, 12, 4)),
    ]
}

fn at(tiles: &[Placed], id: u32) -> Spot {
    tiles.iter().find(|(known, _)| *known == id).unwrap().1
}

fn sound(tiles: &[Placed]) {
    for (n, (a, spot)) in tiles.iter().enumerate() {
        assert!(spot.x + spot.w <= COLUMNS, "{a} is inside");
        for (b, other) in &tiles[n + 1..] {
            assert!(!spot.overlaps(*other), "{a} and {b} overlap");
        }
    }
    let mut again = settle(tiles);
    let mut now = tiles.to_vec();
    again.sort_unstable_by_key(|(id, _)| *id);
    now.sort_unstable_by_key(|(id, _)| *id);
    assert_eq!(again, now, "nothing floats");
}

#[test]
fn a_gap_closes_up() {
    let floating = [(1, Spot::new(0, 3, 6, 2)), (2, Spot::new(0, 9, 6, 2))];
    let settled = settle(&floating);
    assert_eq!(at(&settled, 1).y, 0);
    assert_eq!(at(&settled, 2).y, 2);
}

#[test]
fn tiles_kept_on_top_of_each_other_come_apart() {
    let same = [(1, Spot::new(0, 0, 6, 2)), (2, Spot::new(0, 0, 6, 2))];
    sound(&settle(&same));
}

#[test]
fn what_is_in_the_way_moves_down() {
    let moved = place(&returns(), 6, Spot::new(8, 0, 4, 4));
    sound(&moved);
    assert_eq!(at(&moved, 6), Spot::new(8, 0, 4, 4));
    assert_eq!(
        at(&moved, 1),
        Spot::new(0, 0, 6, 2),
        "clear of it, it stays"
    );
    assert_eq!(at(&moved, 2).y, 4);
}

#[test]
fn two_of_one_size_change_places() {
    let moved = place(&returns(), 3, Spot::new(5, 2, 6, 5));
    sound(&moved);
    assert_eq!(at(&moved, 3), Spot::new(6, 2, 6, 5));
    assert_eq!(at(&moved, 4), Spot::new(0, 2, 6, 5));
}

#[test]
fn past_the_middle_of_a_tile_it_goes_below_it() {
    let tiles = [(1, Spot::new(0, 0, 12, 4)), (2, Spot::new(0, 4, 6, 2))];
    let moved = place(&tiles, 2, Spot::new(3, 2, 6, 2));
    assert_eq!(at(&moved, 1).y, 0);
    assert_eq!(at(&moved, 2), Spot::new(3, 4, 6, 2));
}

#[test]
fn every_place_a_tile_can_be_dropped_leaves_the_board_sound() {
    for (id, spot) in returns() {
        for x in 0..=COLUMNS - spot.w {
            for y in 0..14 {
                sound(&place(&returns(), id, Spot { x, y, ..spot }));
            }
        }
    }
}

#[test]
fn a_new_tile_takes_the_first_room_there_is() {
    assert_eq!(free(&[], (6, 5)), Spot::new(0, 0, 6, 5));
    assert_eq!(free(&returns(), (6, 5)), Spot::new(0, 11, 6, 5));
    let half = [(1, Spot::new(0, 0, 6, 5))];
    assert_eq!(free(&half, (6, 5)), Spot::new(6, 0, 6, 5));
    // Kept wider than there are columns, it is cut to them.
    assert_eq!(free(&[], (40, 2)).w, COLUMNS);
    assert_eq!(foot(&returns()), 11);
}

#[test]
fn the_keyboard_moves_past_neighbours_and_stops_at_the_edges() {
    let tiles = returns();
    assert_eq!(stepped(&tiles, 1, Way::Left), None);
    assert_eq!(stepped(&tiles, 1, Way::Right).map(|s| s.x), Some(1));
    assert_eq!(stepped(&tiles, 1, Way::Up), None);
    let down = stepped(&tiles, 1, Way::Down).unwrap();
    let moved = place(&tiles, 1, down);
    sound(&moved);
    assert!(at(&moved, 1).y > at(&moved, 3).y, "under the chart");
    let up = stepped(&tiles, 5, Way::Up).unwrap();
    sound(&place(&tiles, 5, up));
    assert_eq!(up.y, 2);
}

#[test]
fn stretching_keeps_to_the_columns_and_the_least_size() {
    let spot = Spot::new(6, 0, 6, 4);
    assert_eq!(stretched(spot, Way::Right, (3, 4)), spot);
    assert_eq!(stretched(spot, Way::Up, (3, 4)), spot);
    assert_eq!(stretched(spot, Way::Left, (3, 4)).w, 5);
    assert_eq!(stretched(spot, Way::Down, (3, 4)).h, 5);
    // One kept by hand out of bounds is brought in.
    let wild = Spot::new(40, 0, 90, 0).within((3, 4));
    assert_eq!(wild, Spot::new(0, 0, COLUMNS, 4));
}

fn date(name: &str) -> Blank {
    Blank {
        accepts: Accepts::Date,
        ..Blank::named(name)
    }
}

#[test]
fn a_filter_fills_the_blank_of_its_name_unless_told_otherwise() {
    let blanks = [date("since"), date("paid_from"), Blank::named("reason")];
    let shown = Shown::of(7);
    let since = date("since");
    let name =
        |shown: &Shown, filter: &Blank| shown.filled(filter, &blanks).map(|b| b.name.to_string());
    assert_eq!(name(&shown, &since).as_deref(), Some("since"));
    let picked = shown.filling("since", Some(Fed::Blank("paid_from".into())));
    assert_eq!(name(&picked, &since).as_deref(), Some("paid_from"));
    let column = picked
        .clone()
        .filling("since", Some(Fed::Column("sales.orders.at".into())));
    assert_eq!(name(&column, &since), None, "a column, not a blank");
    let none = picked.filling("since", None);
    assert_eq!(none.fills.len(), 1, "said again, not twice");
    assert_eq!(name(&none, &since), None);
    // A blank of its name that takes something else isn't filled.
    assert_eq!(name(&Shown::of(7), &date("reason")), None);
    // Nor one the question no longer has.
    assert_eq!(
        name(
            &Shown::of(7).filling("since", Some(Fed::Blank("gone".into()))),
            &since
        ),
        None
    );
}

#[test]
fn several_values_go_only_where_several_do() {
    let list = |many| Blank {
        accepts: Accepts::List,
        many,
        ..Blank::named("reason")
    };
    assert!(suits(&list(true), &list(true)));
    assert!(!suits(&list(true), &list(false)));
    assert!(suits(&list(false), &list(true)));
    assert!(!suits(&list(true), &Blank::named("reason")));
}

#[test]
fn tiles_come_and_go_and_the_space_closes_up() {
    let board = Board::named("Returns")
        .with(0, ask(1), Chart::Figure)
        .with(0, ask(2), Chart::Columns)
        .with(0, Shows::Heading("Why".into()), Chart::Table)
        .with(0, ask(2), Chart::Table);
    sound(&board.placed(0));
    assert_eq!(board.questions(), [1, 2]);
    let before = board.clone();
    let fewer = board.without(2);
    sound(&fewer.placed(0));
    assert_eq!(fewer.tiles.len(), 3);
    assert_ne!(before, fewer, "the one before is as it was");
    assert_eq!(fewer.next_id(), 5);
    let said = fewer.saying(3, "Why they came back").saying(1, "not words");
    assert_eq!(
        said.tile(3).unwrap().shows,
        Shows::Heading("Why they came back".into())
    );
    assert!(said.tile(1).unwrap().shown().is_some());
}

#[test]
fn a_filter_taken_off_leaves_nothing_said_of_it() {
    let shown = Shown::of(1).filling("since", None);
    let board = Board {
        filters: vec![date("since")],
        ..Board::named("x").with(0, Shows::Question(Box::new(shown)), Chart::Line)
    };
    let without = board.without_filter("since");
    assert_eq!(without.filters, []);
    assert_eq!(without.tiles[0].shown().unwrap().fills, []);
}

/// A board of one question a tile, where `spots` has them.
fn board(spots: &[Spot]) -> Board {
    Board {
        tiles: (1_u32..)
            .zip(spots)
            .map(|(id, spot)| Tile {
                tab: 0,
                id,
                spot: *spot,
                shows: Shows::Question(Box::new(Shown::of(i64::from(id)))),
            })
            .collect(),
        ..Board::default()
    }
}

#[test]
fn a_question_goes_beside_a_tile_and_nothing_overlaps() {
    let half = Spot::new(0, 0, 6, 5);
    let right = board(&[half]).beside(1, 9, Chart::Bars);
    assert_eq!(at(&right.placed(0), 2), Spot::new(6, 0, 6, 5));

    let left = board(&[Spot::new(6, 0, 6, 5)]).beside(1, 9, Chart::Bars);
    assert_eq!(at(&left.placed(0), 2), Spot::new(0, 0, 6, 5));

    let across = board(&[Spot::new(0, 0, 12, 4), Spot::new(0, 4, 6, 5)]);
    let under = across.beside(1, 9, Chart::Bars);
    assert_eq!(at(&under.placed(0), 3), Spot::new(0, 4, 6, 5));
    assert_eq!(at(&under.placed(0), 2), Spot::new(0, 9, 6, 5), "it moved");

    // The tile was taken off meanwhile: it still goes on.
    let gone = board(&[half]).beside(7, 9, Chart::Bars);
    assert_eq!(gone.questions(), [1, 9]);
    for board in [right, left, under, gone] {
        sound(&board.placed(0));
    }
}

#[test]
fn a_question_takes_a_tiles_place_with_its_filters() {
    let mut one = board(&[Spot::new(3, 0, 6, 5)]);
    one = one.changing(1, |shown| Shown {
        name: Some("Its own name".into()),
        ..shown.filling("since", Some(Fed::Blank("from_day".into())))
    });
    let fills = one.tile(1).unwrap().shown().unwrap().fills.clone();
    let next = one.instead(1, 9, Chart::Bars);
    let tile = next.tile(1).unwrap();
    assert_eq!(tile.spot, Spot::new(3, 0, 6, 5));
    let shown = tile.shown().unwrap();
    assert_eq!((shown.question, shown.name.as_deref()), (9, None));
    assert_eq!(shown.fills, fills);
    assert_eq!(next.instead(7, 4, Chart::Bars).questions(), [4, 9]);
}

#[test]
fn pages_hold_their_own_tiles() {
    let one = Board::named("x")
        .with(0, ask(1), Chart::Columns)
        .with(0, ask(2), Chart::Columns);
    let (two, second) = one.clone().with_tab();
    let first = two.tabs[0].id;
    assert_eq!(two.tabs.len(), 2, "what was there has a page too");
    assert_eq!((two.on(first).count(), two.on(second).count()), (2, 0));

    // Each page is packed by itself: both start at the top.
    let more = two.with(second, ask(3), Chart::Columns);
    assert_eq!(at(&more.placed(second), 3).y, 0);
    sound(&more.placed(first));
    let beside = more.clone().beside(3, 4, Chart::Columns);
    assert_eq!(beside.on(second).count(), 2);

    // One moved leaves no space behind it.
    let moved = more.clone().on_tab(1, second);
    assert_eq!((moved.on(first).count(), moved.on(second).count()), (1, 2));
    assert_eq!(at(&moved.placed(first), 2).y, 0);
    sound(&moved.placed(second));
    assert_eq!(more.clone().on_tab(1, 99), more, "no such page");

    // One page left is none: its tiles are the dashboard.
    let left = more.clone().without_tab(first);
    assert_eq!(left.tabs, []);
    assert_eq!(left.placed(0).len(), 1);
    assert_eq!(more.without_tab(second), one, "as it was before");
}

#[test]
fn a_page_is_renamed_moved_and_found() {
    let (board, second) = Board::named("x").with_tab();
    let first = board.tabs[0].id;
    let board = board.tab_named(second, "Costs").tab_moved(second, false);
    let names: Vec<&str> = board.tabs.iter().map(|t| &*t.name).collect();
    assert_eq!(names, ["Costs", "Tab 1"]);
    assert_eq!(
        board.clone().tab_moved(second, false),
        board,
        "first already"
    );
    assert_eq!(board.clone().tab_moved(first, true), board, "last already");
    assert_eq!((board.page(first), board.page(99)), (first, second));
    assert_eq!(Board::named("y").page(7), 0);
}

#[test]
fn a_tile_whose_page_is_gone_is_on_the_first() {
    let (board, second) = Board::named("x").with_tab();
    let mut board = board.with(second, ask(1), Chart::Columns);
    board.tiles[0].tab = 42;
    let mended = board.mended();
    assert_eq!(mended.tiles[0].tab, mended.tabs[0].id);
}

fn ask(id: i64) -> Shows {
    Shows::Question(Box::new(Shown::of(id)))
}
