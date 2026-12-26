//! The filter bar driven as a person would in GPUI's test window: "+
//! Filter", a column and a test picked, a value typed, Return; chips
//! changed and removed. No server: plans and statistics aren't asked.

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, prelude::*};
use sequelizer_engine::filter::{Filter, Test, TestKind, Unit};

use super::{FilterBar, FilterEvent, test_of};

#[test]
fn a_draft_is_a_filter_only_when_its_test_has_what_it_needs() {
    let none: [Box<str>; 0] = [];
    assert_eq!(
        test_of(TestKind::Equals, " paid ", Unit::Hour, &none),
        Some(Test::Equals("paid".into()))
    );
    assert_eq!(test_of(TestKind::Equals, "  ", Unit::Hour, &none), None);
    assert_eq!(
        test_of(TestKind::IsNull, "", Unit::Hour, &none),
        Some(Test::IsNull)
    );
    assert_eq!(
        test_of(TestKind::InLast, "3", Unit::Day, &none),
        Some(Test::InLast {
            amount: 3,
            unit: Unit::Day
        })
    );
    // A whole number above zero, nothing else.
    assert_eq!(test_of(TestKind::InLast, "0", Unit::Day, &none), None);
    assert_eq!(test_of(TestKind::InLast, "1.5", Unit::Day, &none), None);
    // "is one of": the chosen values, and what is typed, once.
    let chosen: [Box<str>; 2] = ["pending".into(), "paid".into()];
    assert_eq!(
        test_of(TestKind::OneOf, "held", Unit::Hour, &chosen),
        Some(Test::OneOf(
            ["pending".into(), "paid".into(), "held".into()].into()
        ))
    );
    assert_eq!(
        test_of(TestKind::OneOf, "paid", Unit::Hour, &chosen),
        Some(Test::OneOf(["pending".into(), "paid".into()].into()))
    );
    assert_eq!(test_of(TestKind::OneOf, "", Unit::Hour, &none), None);
}

fn bench(
    cx: &mut TestAppContext,
) -> (
    Entity<FilterBar>,
    Entity<Vec<FilterEvent>>,
    &mut VisualTestContext,
) {
    cx.update(|cx| {
        crate::field::bind_keys(cx);
        super::bind_keys(cx);
    });
    let (bar, cx) = cx.add_window_view(|_, cx| {
        let mut bar = FilterBar::new(None, cx);
        bar.set_table(
            vec![
                ("id".into(), "bigint".into()),
                ("status".into(), "text".into()),
                ("placed_at".into(), "timestamp with time zone".into()),
            ],
            48_000_000,
            None,
            None,
            cx,
        );
        bar
    });
    let events = cx.new(|_| Vec::new());
    cx.update(|_, cx| {
        // The handle the subscription keeps, to note each event.
        let noted = events.clone();
        cx.subscribe(&bar, move |_, event: &FilterEvent, cx| {
            noted.update(cx, |events, _| events.push(*event));
        })
        .detach();
    });
    cx.run_until_parked();
    (bar, events, cx)
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is drawn"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

/// Whether the editor is open. (A test window keeps every bound ever
/// drawn, so the editor's can't say it has closed.)
fn editing(bar: &Entity<FilterBar>, cx: &VisualTestContext) -> bool {
    bar.read_with(cx, |bar, _| bar.draft.is_some())
}

fn chips(bar: &Entity<FilterBar>, cx: &VisualTestContext) -> Vec<String> {
    bar.read_with(cx, |bar, _| {
        bar.filters().iter().map(Filter::describe).collect()
    })
}

#[gpui::test]
fn a_filter_is_made_from_a_column_a_test_and_a_value(cx: &mut TestAppContext) {
    let (bar, events, cx) = bench(cx);
    click(cx, "filter-add");
    // Found by name, Return takes it; the next words typed are its value.
    cx.simulate_input("STAT");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("paid");
    cx.simulate_keystrokes("enter");
    assert_eq!(chips(&bar, cx), ["status = paid"]);
    assert!(!editing(&bar, cx), "Return applies and closes");

    // A time column starts at "in the last 1 hour"; the unit changes it.
    click(cx, "filter-add");
    click(cx, "filter-column-2");
    let words = bar.read_with(cx, |bar, cx| {
        bar.draft
            .as_ref()
            .map(|d| (d.kind, d.field.read(cx).text().to_owned()))
    });
    assert_eq!(words, Some((TestKind::InLast, "1".to_owned())));
    click(cx, "filter-apply");
    assert_eq!(
        chips(&bar, cx),
        ["status = paid", "placed_at in last 1 hour"]
    );
    assert_eq!(
        events.read_with(cx, |events, _| events.len()),
        2,
        "each applied filter reads the rows again"
    );
}

#[gpui::test]
fn a_chip_opens_its_filter_to_change_and_its_cross_removes_it(cx: &mut TestAppContext) {
    let (bar, events, cx) = bench(cx);
    bar.update(cx, |bar, cx| {
        bar.add(
            vec![
                Filter {
                    column: "status".into(),
                    type_name: "text".into(),
                    test: Test::Equals("paid".into()),
                },
                Filter {
                    column: "id".into(),
                    type_name: "bigint".into(),
                    test: Test::Above("100".into()),
                },
            ],
            cx,
        );
    });
    cx.run_until_parked();
    click(cx, "filter-chip-0");
    // Opened on its own test and value; the test changes, the value stays.
    click(cx, "filter-test");
    click(cx, "filter-tests-3");
    cx.simulate_keystrokes("enter");
    assert_eq!(chips(&bar, cx), ["status ≠ paid", "id > 100"]);
    // Escape closes without changing anything.
    click(cx, "filter-chip-1");
    cx.simulate_input("5");
    cx.simulate_keystrokes("escape");
    assert_eq!(chips(&bar, cx), ["status ≠ paid", "id > 100"]);
    assert!(!editing(&bar, cx));
    click(cx, "filter-remove-0");
    assert_eq!(chips(&bar, cx), ["id > 100"]);
    // Two added together (one read for both), one changed, one removed.
    assert_eq!(events.read_with(cx, |events, _| events.len()), 3);
}

#[gpui::test]
fn a_filter_without_its_value_is_not_applied(cx: &mut TestAppContext) {
    let (bar, events, cx) = bench(cx);
    click(cx, "filter-add");
    click(cx, "filter-apply");
    click(cx, "filter-column-0");
    cx.simulate_keystrokes("enter");
    click(cx, "filter-apply");
    assert_eq!(chips(&bar, cx), Vec::<String>::new());
    assert!(editing(&bar, cx), "still open, waiting for a value");
    assert!(events.read_with(cx, |events, _| events.is_empty()));
}

/// "is" takes one value or several: pressing them chooses and lets go.
#[gpui::test]
fn values_pressed_are_chosen_and_let_go(cx: &mut TestAppContext) {
    let (bar, _, cx) = bench(cx);
    let common = |bar: &Entity<FilterBar>, cx: &mut VisualTestContext| {
        bar.update(cx, |bar, cx| {
            if let Some(draft) = bar.draft.as_mut() {
                draft.common = Some(vec![
                    ("damaged".into(), 0.5),
                    ("late".into(), 0.3),
                    ("other".into(), 0.2),
                ]);
            }
            cx.notify();
        });
        cx.run_until_parked();
    };
    click(cx, "filter-add");
    click(cx, "filter-column-1");
    common(&bar, cx);
    click(cx, "filter-common-0");
    click(cx, "filter-common-1");
    click(cx, "filter-common-2");
    click(cx, "filter-common-1");
    click(cx, "filter-apply");
    let test = |bar: &Entity<FilterBar>, cx: &VisualTestContext| {
        bar.read_with(cx, |bar, _| bar.filters().first().map(|f| f.test.clone()))
    };
    assert_eq!(
        test(&bar, cx),
        Some(Test::OneOf(["damaged".into(), "other".into()].into()))
    );
    // Opened again, letting one go leaves the other alone.
    click(cx, "filter-chip-0");
    common(&bar, cx);
    click(cx, "filter-common-0");
    click(cx, "filter-apply");
    assert_eq!(test(&bar, cx), Some(Test::Equals("other".into())));
    // Its one value is lit too, and pressing it lets it go.
    click(cx, "filter-chip-0");
    common(&bar, cx);
    click(cx, "filter-common-2");
    click(cx, "filter-apply");
    assert!(editing(&bar, cx), "nothing to filter by");
}
