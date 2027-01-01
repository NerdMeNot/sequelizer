//! Which charts fit which rows, and the figures each draws.

use super::{Chart, Holds, Look, OTHER, Plot, Row, Rows, line_typed};

fn columns(names: &[&str]) -> Vec<Box<str>> {
    names.iter().map(|n| Box::from(*n)).collect()
}

fn rows(cells: &[&[&str]]) -> Vec<Row> {
    cells
        .iter()
        .map(|row| {
            row.iter()
                .map(|c| (*c != "∅").then(|| Box::from(*c)))
                .collect()
        })
        .collect()
}

fn fitting(columns: &[Box<str>], rows: &[Row]) -> Vec<Chart> {
    let read = Rows::new(columns, rows);
    Chart::ALL.into_iter().filter(|c| read.fits(*c)).collect()
}

#[test]
fn a_date_and_a_number_are_columns_and_what_fits_is_what_the_board_offers() {
    let names = columns(&["week", "refunds"]);
    let read = rows(&[
        &["2026-10-05 00:00:00+00", "41"],
        &["2026-10-12 00:00:00+00", "38"],
        &["2026-10-19 00:00:00+00", "44"],
    ]);
    let shown = Rows::new(&names, &read);
    assert_eq!(shown.pick(), Chart::Columns);
    assert_eq!(shown.said(), "a date and a number");
    assert_eq!(
        fitting(&names, &read),
        [
            Chart::Columns,
            Chart::Line,
            Chart::Area,
            Chart::Figure,
            Chart::Goal,
            Chart::Table
        ]
    );
}

#[test]
fn a_blank_name_is_said_and_pressing_it_finds_its_rows() {
    let names = columns(&["publisher", "heroes"]);
    let read = rows(&[&["Marvel", "387"], &["", "17"], &["∅", "3"]]);
    let shown = Rows::new(&names, &read);
    let plot = shown.plot(Chart::Bars);
    let Plot::Along { marks, .. } = &plot else {
        panic!("not along");
    };
    assert_eq!(
        *marks,
        ["Marvel".into(), "(blank)".into(), "(empty)".into()] as [Box<str>; 3]
    );
    assert_eq!(shown.held(&plot, 1, None), Some(vec![(0, Some("".into()))]));
    assert_eq!(shown.held(&plot, 2, None), Some(vec![(0, None)]));
}

#[test]
fn names_and_a_number_are_bars_largest_first_and_a_share_folds_the_rest() {
    let names = columns(&["reason", "refunds"]);
    let read = rows(&[
        &["late", "20"],
        &["damaged", "60"],
        &["∅", "9"],
        &["a", "5"],
        &["b", "4"],
        &["c", "2"],
    ]);
    let shown = Rows::new(&names, &read);
    assert_eq!(shown.pick(), Chart::Bars);
    let Plot::Along { marks, series } = shown.plot(Chart::Bars) else {
        panic!("not along");
    };
    assert_eq!(marks.first().map(|m| &**m), Some("damaged"));
    assert_eq!(marks.get(2).map(|m| &**m), Some("(empty)"));
    assert_eq!(series.len(), 1);
    let Plot::Along { marks, series } = shown.plot(Chart::Share) else {
        panic!("not along");
    };
    assert_eq!(marks.len(), 5);
    assert_eq!(marks.last().map(|m| &**m), Some(OTHER));
    assert_eq!(series[0].values.last(), Some(&Some(6.)));
}

#[test]
fn a_few_codes_and_a_number_are_bars_by_code() {
    let names = columns(&["status", "refunds"]);
    let by_status = rows(&[&["1", "4"], &["2", "5"], &["9", "2"]]);
    let read = Rows::new(&names, &by_status);
    assert_eq!(read.pick(), Chart::Bars);
    assert_eq!(read.measure().as_deref(), Some("refunds"));
    assert_eq!(read.names_itself().as_deref(), Some("Refunds by status"));
    let unnamed = columns(&["status", "count"]);
    assert_eq!(Rows::new(&unnamed, &by_status).names_itself(), None);
    let Plot::Along { marks, .. } = read.plot(Chart::Bars) else {
        panic!("not along a side");
    };
    assert_eq!(marks, ["2".into(), "1".into(), "9".into()] as [Box<str>; 3]);
    // The same number twice names nothing, and nor does a fraction.
    for first in ["1", "2.5"] {
        let pairs = rows(&[&["1", "4"], &[first, "5"], &["9", "2"]]);
        assert_eq!(Rows::new(&names, &pairs).pick(), Chart::Table);
    }
}

#[test]
fn a_date_a_name_and_a_number_stack_each_name_a_series_in_time_order() {
    let names = columns(&["week", "channel", "orders"]);
    let read = rows(&[
        &["2026-11-09", "app", "3"],
        &["2026-11-02", "web", "10"],
        &["2026-11-09", "web", "12"],
    ]);
    let shown = Rows::new(&names, &read);
    assert_eq!(shown.pick(), Chart::Stacked);
    let Plot::Along { marks, series } = shown.plot(Chart::Stacked) else {
        panic!("not along");
    };
    assert_eq!(&*marks[0], "2026-11-02");
    assert_eq!(&*series[0].name, "web");
    assert_eq!(series[0].values, [Some(10.), Some(12.)]);
    assert_eq!(series[1].values, [None, Some(3.)]);
}

#[test]
fn several_measures_are_never_added_into_other() {
    let names = columns(&["day", "a", "b", "c", "d", "e"]);
    let read = rows(&[
        &["2026-11-02", "1", "2", "3", "4", "5"],
        &["2026-11-03", "1", "2", "3", "4", "5"],
    ]);
    let shown = Rows::new(&names, &read);
    assert_eq!(shown.pick(), Chart::Table);
    let Plot::Along { series, .. } = shown.plot(Chart::Line) else {
        panic!("not along");
    };
    assert_eq!(series.len(), 4);
    assert!(series.iter().all(|s| &*s.name != OTHER));
}

#[test]
fn two_things_crossed_are_a_heatmap_the_longer_side_across() {
    let names = columns(&["weekday", "hour", "orders"]);
    let read = rows(&[
        &["Mon", "9", "1"],
        &["Mon", "10", "2"],
        &["Mon", "11", "3"],
        &["Tue", "10", "5"],
        &["Tue", "9", "4"],
    ]);
    let shown = Rows::new(&names, &read);
    assert_eq!(shown.pick(), Chart::Heatmap);
    let Plot::Crossed {
        across,
        down,
        values,
    } = shown.plot(Chart::Heatmap)
    else {
        panic!("not crossed");
    };
    assert_eq!(across, columns(&["9", "10", "11"]));
    assert_eq!(down, columns(&["Mon", "Tue"]));
    assert_eq!(values[1], [Some(4.), Some(5.), None]);
}

#[test]
fn one_number_is_a_figure_and_over_time_it_is_the_newest_with_the_one_before() {
    let names = columns(&["orders"]);
    let one = rows(&[&["1204"]]);
    assert_eq!(Rows::new(&names, &one).pick(), Chart::Figure);
    let names = columns(&["day", "orders"]);
    // Read newest first: drawn oldest first all the same.
    let read = rows(&[&["2026-11-03", "12"], &["2026-11-02", "10"]]);
    let Plot::Figure {
        now, before, way, ..
    } = Rows::new(&names, &read).plot(Chart::Figure)
    else {
        panic!("not a figure");
    };
    assert!((now - 12.).abs() < f64::EPSILON);
    assert_eq!(before, Some(("2026-11-02".into(), 10.)));
    assert_eq!(way, [10., 12.]);
}

#[test]
fn steps_that_fall_are_a_funnel_in_their_own_order_and_rising_ones_are_not() {
    let names = columns(&["step", "people"]);
    let falls = rows(&[&["Basket", "10"], &["Paid", "4"]]);
    let rises = rows(&[&["Paid", "4"], &["Basket", "10"]]);
    assert!(Rows::new(&names, &falls).fits(Chart::Funnel));
    assert!(!Rows::new(&names, &rises).fits(Chart::Funnel));
}

#[test]
fn rows_that_fit_nothing_stay_a_table_whatever_is_asked() {
    let names = columns(&["id", "email"]);
    let read = rows(&[&["1", "a@b.c"]]);
    let shown = Rows::new(&names, &read);
    assert_eq!(shown.pick(), Chart::Table);
    assert_eq!(shown.plot(Chart::Bars), Plot::Table);
    let none: [Row; 0] = [];
    let empty = Rows::new(&names, &none);
    assert_eq!(empty.holds(0), Holds::Words);
    assert_eq!(empty.pick(), Chart::Table);
    // A row shorter than its columns is read as empty, not refused.
    let short = rows(&[&["2026-11-02"], &["2026-11-03"]]);
    let days = columns(&["day", "orders"]);
    assert_eq!(Rows::new(&days, &short).pick(), Chart::Table);
}

#[test]
fn of_what_stands_out_the_farthest_is_asked_about() {
    let values = [10., 11., 9., 60., 10., 12., 11., 9., 10., 40., 11., 10.].map(Some);
    let look = Look::of(Chart::Columns);
    assert_eq!(look.farthest(&values), Some((3, true)));
    let low = [100., 101., 99., 10., 100., 102., 101., 99.].map(Some);
    assert_eq!(look.farthest(&low), Some((3, false)));
    assert_eq!(look.farthest(&[Some(1.), Some(9.)]), None);
    let set = Look {
        stands_above: Some(1.),
        ..look
    };
    assert_eq!(set.farthest(&values), None, "the person said what does");
}

#[test]
fn what_stands_out_is_what_was_set_or_what_is_far_from_the_rest() {
    let values: Vec<Option<f64>> = [41., 38., 44., 40., 43., 47., 96., 112., 58.]
        .map(Some)
        .to_vec();
    assert_eq!(Look::default().standing_out(&values), [6, 7]);
    let set = Look {
        stands_above: Some(50.),
        ..Look::default()
    };
    assert_eq!(set.standing_out(&values), [6, 7, 8]);
}

#[test]
fn a_line_is_typed_as_a_value_and_its_word() {
    assert_eq!(line_typed("60, “usual”"), Some((60., "usual".into())));
    assert_eq!(line_typed("60"), Some((60., "".into())));
    assert_eq!(line_typed("usual"), None);
}

#[test]
fn every_charts_key_finds_it_again() {
    for chart in Chart::ALL {
        assert_eq!(Chart::of_key(chart.key()), Some(chart));
    }
}

#[test]
fn a_mark_says_which_rows_it_is_made_of() {
    let held = |names: &[&str], cells: &[&[&str]], chart, mark, part| {
        let (names, cells) = (columns(names), rows(cells));
        let read = Rows::new(&names, &cells);
        read.held(&read.plot(chart), mark, part)
    };
    let at = |at: usize, value: &str| (at, Some(Box::from(value)));
    let parts: &[&[&str]] = &[
        &["2026-10-01", "late", "2"],
        &["2026-10-01", "damaged", "40"],
        &["2026-11-01", "late", "8"],
    ];
    let stacked = |mark, part| {
        let names = ["month", "reason", "refunds"];
        held(&names, parts, Chart::Stacked, mark, part)
    };
    // The largest series is the first.
    assert_eq!(
        stacked(0, Some(0)),
        Some(vec![at(0, "2026-10-01"), at(1, "damaged")])
    );
    assert_eq!(stacked(1, None), Some(vec![at(0, "2026-11-01")]));
    assert_eq!(stacked(9, None), None);

    let reasons: &[&[&str]] = &[
        &["late", "20"],
        &["∅", "9"],
        &["a", "5"],
        &["b", "4"],
        &["c", "3"],
        &["d", "2"],
    ];
    let named = |chart, mark| held(&["reason", "refunds"], reasons, chart, mark, None);
    assert_eq!(named(Chart::Bars, 0), Some(vec![at(0, "late")]));
    assert_eq!(named(Chart::Bars, 1), Some(vec![(0, None)]));
    // Several reasons at once are no one value.
    assert_eq!(named(Chart::Share, 4), None);

    let whole = held(&["refunds"], &[&["519"]], Chart::Figure, 0, None);
    assert_eq!(whole, Some(Vec::new()));
    let newest = held(
        &["month", "n"],
        &[&["2026-11-01", "4"], &["2026-10-01", "3"]],
        Chart::Figure,
        0,
        None,
    );
    assert_eq!(newest, Some(vec![at(0, "2026-11-01")]));
}

#[test]
fn a_year_or_a_month_names_rows_and_is_never_what_is_drawn() {
    let along = |names: &[&str], cells: &[&[&str]]| {
        let (names, read) = (columns(names), rows(cells));
        let shown = Rows::new(&names, &read);
        let chart = shown.pick();
        let Plot::Along { marks, series } = shown.plot(chart) else {
            return (chart, Vec::new(), Vec::new());
        };
        let marks = marks.iter().map(ToString::to_string).collect();
        (chart, marks, series[0].values.clone())
    };
    // One year's months by name: bars by month, as they came.
    let named: &[&[&str]] = &[&["2013", "Jan", "521"], &["2013", "Feb", "1261"]];
    assert_eq!(
        along(&["year", "month_name", "cancelled"], named),
        (
            Chart::Bars,
            vec!["Jan".to_owned(), "Feb".to_owned()],
            vec![Some(521.), Some(1261.)]
        )
    );
    // By number, in their own order.
    let numbered: &[&[&str]] = &[&["2013", "10", "236"], &["2013", "9", "452"]];
    assert_eq!(
        along(&["year", "month", "cancelled"], numbered).1,
        ["9", "10"]
    );
    // Years are a time, oldest first.
    let years: &[&[&str]] = &[&["2014", "5"], &["2013", "9"], &["2012", "7"]];
    let (chart, marks, _) = along(&["year", "flights"], years);
    assert_eq!(chart, Chart::Columns);
    assert_eq!(marks, ["2012", "2013", "2014"]);
    // Months of two years are crossed, never two bars called "1".
    let two: &[&[&str]] = &[
        &["2013", "1", "5"],
        &["2013", "2", "6"],
        &["2014", "1", "7"],
        &["2014", "2", "8"],
    ];
    assert_eq!(along(&["year", "month", "n"], two).0, Chart::Heatmap);
}

#[test]
fn a_year_that_is_the_answer_or_repeats_is_left_as_it_was() {
    let (names, one) = (columns(&["latest_year"]), rows(&[&["2013"]]));
    assert_eq!(Rows::new(&names, &one).pick(), Chart::Figure);
    // A list of records: adding its rows up by year would say nothing.
    let names = columns(&["year", "seats"]);
    let planes = rows(&[&["2004", "55"], &["2004", "182"], &["1998", "182"]]);
    assert_eq!(Rows::new(&names, &planes).pick(), Chart::Table);
    // So many a year is a figure, whatever its size.
    let names = columns(&["carrier", "flights_per_year"]);
    let read = rows(&[&["UA", "2013"], &["AA", "1998"]]);
    assert_eq!(
        Rows::new(&names, &read).measure().as_deref(),
        Some("flights_per_year")
    );
}

#[test]
fn a_single_row_left_by_a_filter_is_still_drawn() {
    let columns = |names: [&str; 2]| names.map(Box::from).to_vec();
    let row = |values: [&str; 2]| -> Vec<Row> { vec![values.map(|v| Some(v.into())).into()] };
    let (names, rows) = (columns(["name", "flights"]), row(["La Guardia", "14046"]));
    let read = Rows::new(&names, &rows);
    assert_eq!(read.drawn_as(Chart::Bars), Chart::Bars);
    assert!(matches!(read.plot(Chart::Bars), Plot::Along { .. }));
    assert!(!read.fits(Chart::Bars), "it isn't offered as one");
    // Not a line of one point.
    let (names, rows) = (columns(["month", "flights"]), row(["2013-07-01", "10025"]));
    let read = Rows::new(&names, &rows);
    assert_eq!(read.drawn_as(Chart::Line), Chart::Columns);
    assert_eq!(read.drawn_as(Chart::Heatmap), Chart::Table);
}

#[test]
fn what_happens_every_week_doesnt_stand_out() {
    let days = |low: &[usize]| -> Vec<Option<f64>> {
        let day = |at: usize| {
            if low.contains(&at) {
                230.
            } else {
                310. + f64::from(u8::try_from(at % 3).unwrap())
            }
        };
        (0..31).map(|at| Some(day(at))).collect()
    };
    let look = Look::default();
    assert_eq!(look.standing_out(&days(&[12])), [12]);
    let weekends = [0, 1, 5, 6, 12, 13, 19, 20, 26, 27];
    assert_eq!(look.standing_out(&days(&weekends)), [] as [usize; 0]);
}

/// A chart's page asks this of every row: with each value looked for among
/// all those before it, ten thousand names were fifty million comparisons.
#[test]
fn many_different_names_are_told_apart_at_once() {
    let columns = ["name".into(), "amount".into()];
    let rows: Vec<Row> = (0..20_000)
        .map(|n| -> Row {
            let name = format!("customer number {}", n % 19_999);
            [Some(name.into()), Some(n.to_string().into())].into()
        })
        .collect();
    let started = std::time::Instant::now();
    assert_eq!(Rows::new(&columns, &rows).distinct(0).len(), 19_999);
    assert!(started.elapsed().as_millis() < 500);
}

#[test]
fn names_told_apart_into_parts_stand_on_one_another_the_largest_first() {
    let names = columns(&["region", "status", "orders"]);
    let read = rows(&[
        &["North", "paid", "4"],
        &["North", "late", "1"],
        &["South", "paid", "9"],
        &["South", "∅", "2"],
        &["East", "late", "3"],
    ]);
    let read = Rows::new(&names, &read);
    assert_eq!(read.pick(), Chart::Stacked);
    let plot = read.plot(Chart::Stacked);
    let Plot::Along { marks, series } = &plot else {
        panic!("not stacked: {plot:?}")
    };
    assert_eq!(
        marks.iter().map(|m| &**m).collect::<Vec<_>>(),
        ["South", "North", "East"]
    );
    let parts: Vec<&str> = series.iter().map(|one| &*one.name).collect();
    assert_eq!(parts, ["paid", "late", "(empty)"]);
    assert_eq!(series[1].values, [None, Some(1.), Some(3.)]);
    // A part, and a whole name.
    let held = |mark, part| read.held(&plot, mark, part).unwrap();
    assert_eq!(held(0, Some(2)), [(0, Some("South".into())), (1, None)]);
    assert_eq!(held(1, None), [(0, Some("North".into()))]);

    // A pair that comes twice, an average and what goes below nothing
    // aren't parts of a whole.
    let twice = rows(&[&["a", "x", "1"], &["a", "x", "2"], &["b", "y", "1"]]);
    assert!(!Rows::new(&names, &twice).fits(Chart::Stacked));
    let below = rows(&[&["a", "x", "1"], &["a", "y", "-2"], &["b", "y", "1"]]);
    assert!(!Rows::new(&names, &below).fits(Chart::Stacked));
    let rated = columns(&["region", "status", "avg_days"]);
    let days = rows(&[
        &["a", "x", "1"],
        &["a", "y", "2"],
        &["b", "x", "1"],
        &["b", "y", "1"],
    ]);
    assert_ne!(Rows::new(&rated, &days).pick(), Chart::Stacked);
}

#[test]
fn a_chart_is_read_as_people_call_it_and_as_it_was_written() {
    let read = |text: &str| Look::read(text).map(|look| look.chart);
    assert_eq!(read("Stacked"), Some(Chart::Stacked));
    assert_eq!(read("pie chart"), Some(Chart::Share));
    assert_eq!(read("bar, by region"), Some(Chart::Bars));
    assert_eq!(read("sunburst"), None);
    assert_eq!(read(""), None);
    let goal = Look::read("goal 50000, target").unwrap();
    assert_eq!(goal.line, Some((50_000., "target".into())));
    assert_eq!(Look::read(&goal.written()), Some(goal));
    // Words after a chart are no line of it.
    assert_eq!(Look::read("line over time").unwrap().line, None);
    assert_eq!(Look::read("bars 50").unwrap().line, None);
}
