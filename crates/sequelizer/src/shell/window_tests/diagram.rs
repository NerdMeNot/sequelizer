//! A schema's diagram in a whole work window.

use std::time::Duration;

use gpui::{
    Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext,
    VisualTestContext, point, px,
};
use sequelizer_engine::AiAccess;

use super::{click, shop_window, until};
use crate::shell::Shown;
use crate::shell::diagram::DiagramView;

const ORDERS: &str = "diagram-orders";
const REFUNDS: &str = "diagram-refunds";

/// Opened from the schema's page; pressed, a card is picked, and dragged,
/// it stays where it was put, also once the tab was closed; twice pressed,
/// its table opens.
#[gpui::test]
fn a_schemas_diagram_is_read_moved_and_opens_its_tables(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_window("sqz_window_diagram", AiAccess::Read, cx);
    let shown = |cx: &VisualTestContext| -> Entity<DiagramView> {
        shell.read_with(cx, |shell, _| {
            let object = shell.active_tab().unwrap().object.as_ref().unwrap();
            match &object.view {
                Shown::Diagram(view) => Entity::clone(view),
                _ => panic!("no diagram in front"),
            }
        })
    };
    let place = |selector: &'static str, cx: &mut VisualTestContext| {
        cx.debug_bounds(selector).unwrap().origin
    };
    shell.update_in(cx, |shell, window, cx| {
        shell.open_schema("sales", window, cx);
    });
    until(cx, "the schema's page", |cx| {
        cx.debug_bounds("schema-page-diagram").is_some()
    });
    click("schema-page-diagram", cx);
    until(cx, "both cards", |cx| {
        cx.debug_bounds(ORDERS).is_some() && cx.debug_bounds(REFUNDS).is_some()
    });
    let (orders, refunds) = (place(ORDERS, cx), place(REFUNDS, cx));
    assert!(refunds.x < orders.x, "the key runs to the right");

    // Pressed, it is picked; the ground lets it go.
    assert!(cx.debug_bounds("diagram-open").is_none());
    click(ORDERS, cx);
    assert!(cx.debug_bounds("diagram-open").is_some());
    let ground = cx.debug_bounds("diagram-ground").unwrap();
    cx.simulate_click(ground.origin + point(px(6.), px(6.)), Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("diagram-open").is_none());

    // Dragged, it is where it was let go, and the other isn't moved.
    let from = cx.debug_bounds(ORDERS).unwrap().center();
    let (held, plain) = (MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_down(from, held, plain);
    cx.simulate_mouse_move(from + point(px(20.), px(30.)), held, plain);
    cx.simulate_mouse_up(from + point(px(20.), px(30.)), held, plain);
    cx.run_until_parked();
    let apart = |cx: &mut VisualTestContext| place(ORDERS, cx) - place(REFUNDS, cx);
    let moved = apart(cx);
    let by = moved - (orders - refunds);
    assert!((by.x - px(20.)).abs() < px(1.), "{by:?}");
    assert!((by.y - px(30.)).abs() < px(1.), "{by:?}");
    assert!(cx.debug_bounds("diagram-back").is_some());

    // Kept, and there again in a new tab.
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    shell.update_in(cx, |shell, window, cx| {
        let at = shell.active;
        shell.close_tab(at, window, cx);
        shell.open_diagram("sales", Some("refunds"), window, cx);
    });
    until(cx, "it again, on refunds", |cx| {
        cx.debug_bounds("diagram-open").is_some() && cx.debug_bounds("diagram-back").is_some()
    });
    let again = apart(cx) - moved;
    assert!(
        again.x.abs() < px(1.) && again.y.abs() < px(1.),
        "{again:?}"
    );
    click("diagram-back", cx);
    assert!(cx.debug_bounds("diagram-back").is_none());
    let back = apart(cx) - (orders - refunds);
    assert!(back.x.abs() < px(1.) && back.y.abs() < px(1.), "{back:?}");

    // Found by its name, and taken away as text.
    let view = shown(cx);
    let find = view.read_with(cx, |view, _| Entity::clone(view.finder()));
    find.update(cx, |find, cx| find.set_text("ord", cx));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.picked_name()), "orders");
    click("diagram-export", cx);
    click("diagram-mermaid", cx);
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    let copied = copied.unwrap();
    assert!(
        copied.contains("\"refunds\" }o--|| \"orders\" : \"order_id\""),
        "{copied}"
    );

    // Twice pressed, its table opens.
    let at = cx.debug_bounds(ORDERS).unwrap().center();
    for click_count in [1, 2] {
        cx.simulate_event(MouseDownEvent {
            position: at,
            click_count,
            button: held,
            ..MouseDownEvent::default()
        });
        cx.simulate_event(MouseUpEvent {
            position: at,
            click_count,
            button: held,
            ..MouseUpEvent::default()
        });
    }
    cx.run_until_parked();
    let opened = shell.read_with(cx, |shell, _| {
        let object = shell.active_tab().unwrap().object.as_ref().unwrap();
        matches!(object.view, Shown::Table(_))
    });
    assert!(opened);
}
