//! Editing behaviour, written as before/after pictures: `|` is a cursor,
//! `«` a selection's anchor and `»` its head.

use sequelizer_editor::{Editor, Motion, Selection};

/// Reading and drawing the pictures.
#[cfg(test)]
mod pictures {
    use sequelizer_editor::{Editor, Selection};

    pub fn editor(picture: &str) -> Editor {
        let mut text = String::new();
        let mut cursors = Vec::new();
        let mut anchor = None;
        for c in picture.chars() {
            match c {
                '|' => cursors.push(Selection::cursor(text.len())),
                '«' => anchor = Some(text.len()),
                '»' => {
                    let a = anchor.take().unwrap();
                    cursors.push(Selection::new(a, text.len()));
                }
                c => text.push(c),
            }
        }
        let mut e = Editor::new(&text);
        e.set_selections(cursors);
        e
    }

    pub fn picture(e: &Editor) -> String {
        let text = e.text();
        let marks: Vec<(usize, char)> = e
            .selections()
            .iter()
            .flat_map(|s| {
                if s.is_empty() {
                    vec![(s.head, '|')]
                } else {
                    vec![(s.anchor, '«'), (s.head, '»')]
                }
            })
            .collect();
        let mut out = String::new();
        for (i, c) in text.char_indices() {
            let mut here: Vec<char> = marks.iter().filter(|m| m.0 == i).map(|m| m.1).collect();
            here.sort_unstable_by_key(|m| *m != '«');
            out.extend(here);
            out.push(c);
        }
        let mut end: Vec<char> = marks
            .iter()
            .filter(|m| m.0 == text.len())
            .map(|m| m.1)
            .collect();
        end.sort_unstable_by_key(|m| *m != '«');
        out.extend(end);
        out
    }

    pub fn check(before: &str, act: impl FnOnce(&mut Editor), after: &str) {
        let mut e = editor(before);
        act(&mut e);
        assert_eq!(picture(&e), after, "from {before:?}");
    }
}

use pictures::{check, editor, picture};

#[test]
fn brackets_and_quotes_pair_and_step_over() {
    check("select count|", |e| e.type_text("("), "select count(|)");
    check("select count(|)", |e| e.type_text(")"), "select count()|");
    check("where name = |", |e| e.type_text("'"), "where name = '|'");
    check("where it|", |e| e.type_text("'"), "where it'|");
    check("select «id»", |e| e.type_text("("), "select («id»)");
    check("count(|)", Editor::backspace, "count|");
    check("select |x", |e| e.type_text("("), "select (|x");
}

#[test]
fn enter_keeps_indent_and_opens_blocks() {
    check("    select 1|", Editor::newline, "    select 1\n    |");
    check(
        "where id in (|)",
        Editor::newline,
        "where id in (\n    |\n)",
    );
    check(
        "  where id in (|",
        Editor::newline,
        "  where id in (\n      |",
    );
}

#[test]
fn backspace_in_leading_spaces_goes_to_the_last_tab_stop() {
    check("select\n      |x", Editor::backspace, "select\n    |x");
    check("select\n    |x", Editor::backspace, "select\n|x");
}

#[test]
fn every_cursor_types() {
    check("a|\nb|\nc|", |e| e.type_text(","), "a,|\nb,|\nc,|");
    check("|a\n|b", Editor::delete, "|\n|");
}

#[test]
fn moving_by_words_lines_and_home() {
    check(
        "select o.customer_id|",
        |e| e.move_cursors(Motion::WordLeft, false),
        "select o.|customer_id",
    );
    check(
        "    select 1|",
        |e| e.move_cursors(Motion::LineStart, false),
        "    |select 1",
    );
    check(
        "    |select 1",
        |e| e.move_cursors(Motion::LineStart, false),
        "|    select 1",
    );
    check(
        "«select» 1",
        |e| e.move_cursors(Motion::Right, false),
        "select| 1",
    );
    check(
        "sel|ect",
        |e| e.move_cursors(Motion::LineEnd, true),
        "sel«ect»",
    );
}

#[test]
fn up_and_down_keep_the_goal_column_across_short_lines() {
    let mut e = editor("select long_name|\nx\nfrom orders");
    e.move_cursors(Motion::Down, false);
    assert_eq!(picture(&e), "select long_name\nx|\nfrom orders");
    e.move_cursors(Motion::Down, false);
    assert_eq!(picture(&e), "select long_name\nx\nfrom orders|");
    e.move_cursors(Motion::Up, false);
    e.move_cursors(Motion::Up, false);
    assert_eq!(picture(&e), "select long_name|\nx\nfrom orders");
}

#[test]
fn typing_undoes_by_word_and_redo_restores() {
    let mut e = editor("|");
    for c in "select id".chars() {
        e.type_text(&c.to_string());
    }
    assert_eq!(e.text(), "select id");
    assert!(e.undo());
    assert_eq!(picture(&e), "select |");
    assert!(e.undo());
    assert_eq!(picture(&e), "|");
    assert!(!e.undo());
    assert!(e.redo());
    assert!(e.redo());
    assert_eq!(picture(&e), "select id|");
}

#[test]
fn a_cursor_move_ends_the_undo_step() {
    let mut e = editor("|");
    e.type_text("a");
    e.move_cursors(Motion::Left, false);
    e.move_cursors(Motion::Right, false);
    e.type_text("b");
    e.undo();
    assert_eq!(picture(&e), "a|");
}

#[test]
fn indent_outdent_and_tab() {
    check("«select\nfrom»", Editor::tab, "«    select\n    from»");
    check("«    select\n  from»", Editor::outdent, "«select\nfrom»");
    check("ab|", Editor::tab, "ab  |");
}

#[test]
fn comments_toggle_at_the_common_indent() {
    check(
        "  «select 1\n    from t»",
        Editor::toggle_comment,
        "  «-- select 1\n  --   from t»",
    );
    check(
        "  -- select 1|\n  -- from t",
        Editor::toggle_comment,
        "  select 1|\n  -- from t",
    );
    let mut e = editor("«select\n\nfrom»");
    e.toggle_comment();
    assert_eq!(e.text(), "-- select\n\n-- from");
    e.toggle_comment();
    assert_eq!(e.text(), "select\n\nfrom");
}

#[test]
fn lines_move_duplicate_and_delete() {
    check("a\nb|\nc", |e| e.move_lines(false), "b|\na\nc");
    check("a\nb|\nc", |e| e.move_lines(true), "a\nc\nb|");
    check("a|\nb", |e| e.move_lines(false), "a|\nb");
    check("a|\nb", Editor::duplicate_lines, "a\na|\nb");
    check("a\nb|\nc", Editor::delete_lines, "a\n|c");
    check("a\nb|", Editor::delete_lines, "a|");
}

#[test]
fn cmd_d_selects_the_word_then_its_next_whole_word_matches() {
    let mut e = editor("select id, orders.id, idx from orders where i|d = 1");
    e.select_next_occurrence();
    assert_eq!(
        picture(&e),
        "select id, orders.id, idx from orders where «id» = 1"
    );
    e.select_next_occurrence();
    assert_eq!(
        picture(&e),
        "select «id», orders.id, idx from orders where «id» = 1"
    );
    e.select_next_occurrence();
    assert_eq!(
        picture(&e),
        "select «id», orders.«id», idx from orders where «id» = 1"
    );
    e.select_next_occurrence();
    assert_eq!(
        picture(&e),
        "select «id», orders.«id», idx from orders where «id» = 1",
        "idx is not a match"
    );
    e.type_text("order_id");
    assert_eq!(
        e.text(),
        "select order_id, orders.order_id, idx from orders where order_id = 1"
    );
}

#[test]
fn copy_without_a_selection_copies_the_line_and_pastes_it_above() {
    let mut e = editor("select 1\nfrom t|");
    let (text, whole) = e.copy();
    assert_eq!((text.as_str(), whole), ("from t\n", true));
    e.paste(&text, whole);
    assert_eq!(picture(&e), "select 1\nfrom t\nfrom t|");
}

#[test]
fn pasting_as_many_lines_as_cursors_gives_one_each() {
    check("a|\nb|", |e| e.paste("1\n2", false), "a1|\nb2|");
    check("a|\nb|", |e| e.paste("x", false), "ax|\nbx|");
}

#[test]
fn cursors_added_above_and_below_type_together() {
    let mut e = editor("select a,|\n       b,\n       c");
    e.add_cursor_vertically(true);
    e.add_cursor_vertically(true);
    assert_eq!(e.selections().len(), 3);
    e.single_cursor();
    assert_eq!(e.selections().len(), 1);
}

#[test]
fn input_methods_compose_then_commit() {
    let mut e = editor("select '|'");
    e.replace_and_mark(None, "´", None);
    assert_eq!(e.text(), "select '´'");
    assert_eq!(e.marked_range(), Some(8..10));
    e.replace_text_in_range(None, "é");
    assert_eq!(picture(&e), "select 'é|'");
    assert_eq!(e.marked_range(), None);
}

#[test]
fn changes_report_the_lines_they_touched() {
    let mut e = editor("a\nb|\nc");
    e.take_changes();
    e.newline();
    let changes = e.take_changes();
    assert_eq!(changes.len(), 1);
    let first = changes.first().unwrap();
    assert_eq!((first.start, first.removed, first.inserted), (1, 1, 2));
    assert_eq!(e.take_changes(), [] as [sequelizer_editor::LinesChanged; 0]);
}

#[test]
fn a_large_script_edits_without_rebuilding_everything() {
    let script = "select id, total from orders where id = 1;\n".repeat(20_000);
    let mut e = Editor::new(&script);
    e.set_selections(vec![Selection::cursor(script.len() / 2)]);
    for _ in 0..200 {
        e.type_text("x");
    }
    assert_eq!(e.text().len(), script.len() + 200);
    assert_eq!(e.buffer().line_count(), 20_001);
}
