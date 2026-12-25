//! The editor driven as a person would, in GPUI's test window: typing
//! and the app's own replacements.

use gpui::{
    Context, Entity, IntoElement, Modifiers, MouseButton, ParentElement as _, Render, Styled as _,
    TestAppContext, VisualTestContext, Window, div, point, prelude::*, px,
};

use super::{EditorEvent, SqlEditor};

/// An editor filling a window.
struct Bench {
    editor: Entity<SqlEditor>,
}

impl Render for Bench {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.editor.clone())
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
    bench_of(text, false, cx)
}

fn bench_of<'a>(
    text: &str,
    read_only: bool,
    cx: &'a mut TestAppContext,
) -> (
    Entity<SqlEditor>,
    Entity<Vec<EditorEvent>>,
    &'a mut VisualTestContext,
) {
    cx.update(super::bind_keys);
    let (bench, cx) = cx.add_window_view(|_, cx| Bench {
        editor: cx.new(|cx| {
            if read_only {
                SqlEditor::read_only(text, cx)
            } else {
                SqlEditor::new(text, cx)
            }
        }),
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
    cx.update(|window, cx| {
        // A handle (a counted pointer): focusing needs `cx` mutably.
        let focus = editor.read(cx).focus.clone();
        focus.focus(window, cx);
    });
    cx.simulate_input("SELECT 1");
    assert_eq!(text(&editor, cx), "SELECT 1");
    assert!(events.read_with(cx, |events, _| events.contains(&EditorEvent::Edited)));

    events.update(cx, |events, _| events.clear());
    editor.update(cx, |editor, cx| editor.replace_all("SELECT 2", cx));
    assert_eq!(text(&editor, cx), "SELECT 2");
    assert_eq!(events.read_with(cx, |events, _| events.len()), 0);
}

#[gpui::test]
fn a_read_only_editor_selects_and_copies_but_never_changes(cx: &mut TestAppContext) {
    let (editor, events, cx) = bench_of("CREATE TABLE t ();", true, cx);
    cx.update(|window, cx| {
        // A handle (a counted pointer): focusing needs `cx` mutably.
        let focus = editor.read(cx).focus.clone();
        focus.focus(window, cx);
    });
    cx.simulate_input("x");
    cx.simulate_keystrokes("backspace cmd-a cmd-x cmd-v cmd-z enter");
    assert_eq!(text(&editor, cx), "CREATE TABLE t ();");
    // Select-all still selected the whole script, for copying.
    let selected = editor.read_with(cx, |editor, _| editor.editor.newest().range());
    assert_eq!(selected, 0..18);
    cx.simulate_keystrokes("cmd-c");
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("CREATE TABLE t ();")
    );

    // Nor does a name dropped on it.
    cx.run_until_parked();
    let (on_row, on_editor) = (point(px(40.), px(10.)), point(px(40.), px(60.)));
    cx.simulate_mouse_down(on_row, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(on_editor, Some(MouseButton::Left), Modifiers::none());
    cx.simulate_mouse_up(on_editor, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(text(&editor, cx), "CREATE TABLE t ();");
    assert!(!events.read_with(cx, |events, _| events.contains(&EditorEvent::Edited)));

    // The app's own replacement still goes in.
    editor.update(cx, |editor, cx| editor.replace_all("-- none", cx));
    assert_eq!(text(&editor, cx), "-- none");
}

#[gpui::test]
fn going_to_a_line_puts_it_at_the_top(cx: &mut TestAppContext) {
    let script = "-- a line\n".repeat(300);
    let (editor, _, cx) = bench_of(&script, true, cx);
    // A first frame, so the editor knows its line height.
    cx.simulate_mouse_move(point(px(1.), px(40.)), None, Modifiers::none());
    editor.update(cx, |editor, cx| editor.go_to_line(120, cx));
    cx.simulate_mouse_move(point(px(2.), px(40.)), None, Modifiers::none());
    let (scroll, line_height) = editor.read_with(cx, |editor, _| {
        (
            editor.scroll.y,
            editor.layout.as_ref().map(|layout| layout.line_height),
        )
    });
    let line_height = line_height.unwrap();
    assert_eq!(scroll, line_height * 120.);
    assert_eq!(editor.read_with(cx, |editor, _| editor.cursor()), (121, 1));
    // A line already in view, from the top, is still put at the top.
    editor.update(cx, |editor, cx| editor.go_to_line(2, cx));
    cx.simulate_mouse_move(point(px(3.), px(40.)), None, Modifiers::none());
    assert_eq!(
        editor.read_with(cx, |editor, _| editor.scroll.y),
        line_height * 2.
    );
}

#[gpui::test]
fn appending_keeps_what_is_written_and_undoes_in_one_step(cx: &mut TestAppContext) {
    let (editor, _, cx) = bench("SELECT 1;", cx);
    editor.update(cx, |editor, cx| editor.append("SELECT 2;\n", cx));
    assert_eq!(text(&editor, cx), "SELECT 1;\n\nSELECT 2;");
    editor.update(cx, |editor, cx| editor.append("SELECT 3;", cx));
    assert_eq!(text(&editor, cx), "SELECT 1;\n\nSELECT 2;\n\nSELECT 3;");
    // An editor ending in a line break gets one more, not two.
    let (editor, _, cx) = bench("SELECT 1;\n", cx);
    editor.update(cx, |editor, cx| editor.append("SELECT 2;", cx));
    assert_eq!(text(&editor, cx), "SELECT 1;\n\nSELECT 2;");
    cx.update(|window, cx| {
        // A handle (a counted pointer): focusing needs `cx` mutably.
        let focus = editor.read(cx).focus.clone();
        focus.focus(window, cx);
    });
    cx.simulate_keystrokes("cmd-z");
    assert_eq!(text(&editor, cx), "SELECT 1;\n");
    // A last statement without its `;` gets one, before its comment, so
    // the two stay apart; one ⌘Z takes both back.
    let (editor, _, cx) = bench("SELECT 1 -- first", cx);
    editor.update(cx, |editor, cx| editor.append("SELECT 2;", cx));
    assert_eq!(text(&editor, cx), "SELECT 1; -- first\n\nSELECT 2;");
    cx.update(|window, cx| {
        // A handle (a counted pointer): focusing needs `cx` mutably.
        let focus = editor.read(cx).focus.clone();
        focus.focus(window, cx);
    });
    cx.simulate_keystrokes("cmd-z");
    assert_eq!(text(&editor, cx), "SELECT 1 -- first");
    // An empty editor just takes it.
    let (editor, _, cx) = bench("", cx);
    editor.update(cx, |editor, cx| editor.append("SELECT 2;", cx));
    assert_eq!(text(&editor, cx), "SELECT 2;");
}

#[gpui::test]
fn a_proposed_change_is_kept_undone_or_refined_and_locks_the_text(cx: &mut TestAppContext) {
    let before = "SELECT 1;\nSELECT id\nFROM orders\nLIMIT 10;";
    let (editor, _, cx) = bench(before, cx);
    let range = 10..before.len();
    let statement = "SELECT id\nFROM orders\nLIMIT 10;";
    let after = "SELECT id\nFROM orders\nWHERE paid\nLIMIT 50;";
    let shown = editor.update(cx, |editor, cx| {
        editor.propose(range.clone(), statement, after, cx)
    });
    assert!(shown);
    assert_eq!(
        text(&editor, cx),
        "SELECT 1;\nSELECT id\nFROM orders\nWHERE paid\nLIMIT 50;"
    );
    editor.update(cx, |editor, _| {
        // The added lines, and the line taken out shown above them.
        assert_eq!(
            editor.proposal.as_ref().map(|p| p.added.clone()),
            Some(vec![3, 4])
        );
        assert_eq!(editor.rows.ghosts(), 1);
        assert_eq!(editor.rows.row_of(3), 4);
    });
    cx.update(|window, cx| {
        // A handle (a counted pointer): focusing needs `cx` mutably.
        let focus = editor.read(cx).focus.clone();
        focus.focus(window, cx);
    });
    // Typing does nothing while the change waits.
    cx.simulate_input("x");
    assert_eq!(
        text(&editor, cx),
        "SELECT 1;\nSELECT id\nFROM orders\nWHERE paid\nLIMIT 50;"
    );
    // Refining undoes the first change before showing the next.
    let shown = editor.update(cx, |editor, cx| {
        editor.propose(range.clone(), statement, "SELECT id\nFROM orders;", cx)
    });
    assert!(shown);
    assert_eq!(text(&editor, cx), "SELECT 1;\nSELECT id\nFROM orders;");
    // Undo puts back what was there, with nothing left over.
    editor.update(cx, SqlEditor::reject);
    assert_eq!(text(&editor, cx), before);
    editor.update(cx, |editor, _| assert_eq!(editor.rows.ghosts(), 0));
    // Kept, it is one ⌘Z away from what was there.
    editor.update(cx, |editor, cx| {
        assert!(editor.propose(range.clone(), statement, after, cx));
        editor.keep(cx);
    });
    cx.simulate_input("x");
    assert!(text(&editor, cx).ends_with("LIMIT 50;x"));
    cx.simulate_keystrokes("cmd-z cmd-z");
    assert_eq!(text(&editor, cx), before);
    // A statement that changed meanwhile isn't touched.
    let shown = editor.update(cx, |editor, cx| {
        editor.propose(range, "SELECT 2;", after, cx)
    });
    assert!(!shown);
    assert_eq!(text(&editor, cx), before);
}

/// Scrolling sideways stops at the text: a query that fits stays where it
/// is, and a long one goes no further than its end.
#[gpui::test]
fn scrolling_sideways_stops_at_the_longest_line(cx: &mut TestAppContext) {
    let nudge = |cx: &mut VisualTestContext| {
        cx.simulate_event(gpui::ScrollEvent {
            position: point(px(200.), px(60.)),
            delta: gpui::ScrollDelta::Pixels(point(px(-100_000.), px(0.))),
            ..gpui::ScrollEvent::default()
        });
        cx.run_until_parked();
    };
    let across = |editor: &Entity<SqlEditor>, cx: &mut VisualTestContext| {
        editor.read_with(cx, |editor, _| editor.scroll.x)
    };
    let (editor, _, cx) = bench_of("select * from flights where month = :month;", true, cx);
    cx.run_until_parked();
    nudge(cx);
    assert_eq!(across(&editor, cx), px(0.));

    // A line longer than the editor scrolls, and its end stays in view.
    let long = format!("select '{}'", "a".repeat(2_000));
    editor.update(cx, |editor, cx| editor.replace_all(&long, cx));
    cx.run_until_parked();
    nudge(cx);
    let (end, char_width) = editor.read_with(cx, |editor, _| {
        let layout = editor.layout.as_ref().unwrap();
        (layout.lines[0].width, layout.char_width)
    });
    let furthest = across(&editor, cx);
    assert!(
        furthest > px(0.) && furthest < end,
        "{furthest:?} of {end:?}"
    );
    assert!(end - furthest > char_width * 10.);

    // Made short again, it comes back.
    editor.update(cx, |editor, cx| editor.replace_all("select 1", cx));
    cx.run_until_parked();
    cx.simulate_mouse_move(point(px(2.), px(40.)), None, Modifiers::none());
    nudge(cx);
    assert_eq!(across(&editor, cx), px(0.));
}
