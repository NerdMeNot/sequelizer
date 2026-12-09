//! The editor driven as a person would, in GPUI's test window: typing,
//! the app's own replacements, and a name dragged in from a row.

use gpui::{
    Context, Entity, IntoElement, Modifiers, MouseButton, ParentElement as _, Render, Styled as _,
    TestAppContext, VisualTestContext, Window, div, point, prelude::*, px,
};

use super::{DraggedText, EditorEvent, SqlEditor};
use crate::theme::Appearance;

/// A row that can be dragged (20 px tall, at the top) above an editor.
struct Bench {
    editor: Entity<SqlEditor>,
}

impl Render for Bench {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let dragged = DraggedText {
            text: "public.orders".into(),
            appearance: Appearance::default(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("row")
                    .h(px(20.))
                    .w_full()
                    .on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone())),
            )
            .child(div().flex_1().child(self.editor.clone()))
    }
}

/// The editor in a window, with every event it emits collected.
fn bench<'a>(
    text: &str,
    cx: &'a mut TestAppContext,
) -> (
    Entity<SqlEditor>,
    Entity<Vec<EditorEvent>>,
    &'a mut VisualTestContext,
) {
    cx.update(super::bind_keys);
    let (bench, cx) = cx.add_window_view(|_, cx| Bench {
        editor: cx.new(|cx| SqlEditor::new(text, cx)),
    });
    let editor = bench.read_with(cx, |bench, _| bench.editor.clone());
    let events = cx.new(|_| Vec::new());
    cx.update(|_, cx| {
        let events = events.clone();
        cx.subscribe(&editor, move |_, event: &EditorEvent, cx| {
            events.update(cx, |events, _| events.push(event.clone()));
        })
        .detach();
    });
    (editor, events, cx)
}

fn text(editor: &Entity<SqlEditor>, cx: &VisualTestContext) -> String {
    editor.read_with(cx, |editor, _| editor.editor.text().to_owned())
}

#[gpui::test]
fn typing_is_an_edit_and_the_apps_own_replacement_is_not(cx: &mut TestAppContext) {
    let (editor, events, cx) = bench("", cx);
    cx.update(|window, cx| editor.read(cx).focus.focus(window));
    cx.simulate_input("SELECT 1");
    assert_eq!(text(&editor, cx), "SELECT 1");
    assert!(events.read_with(cx, |events, _| events.contains(&EditorEvent::Edited)));

    events.update(cx, |events, _| events.clear());
    editor.update(cx, |editor, cx| editor.replace_all("SELECT 2", cx));
    assert_eq!(text(&editor, cx), "SELECT 2");
    assert_eq!(events.read_with(cx, |events, _| events.len()), 0);
}

#[gpui::test]
fn a_name_dragged_from_a_row_is_typed_where_it_is_dropped(cx: &mut TestAppContext) {
    let (editor, events, cx) = bench("", cx);
    cx.run_until_parked();
    let (on_row, on_editor) = (point(px(40.), px(10.)), point(px(40.), px(60.)));
    cx.simulate_mouse_down(on_row, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(on_editor, Some(MouseButton::Left), Modifiers::none());
    cx.simulate_mouse_up(on_editor, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(text(&editor, cx), "public.orders");
    // A drop is the person's edit: it keeps a preview tab.
    assert!(events.read_with(cx, |events, _| events.contains(&EditorEvent::Edited)));
}
