//! A query tab kept in the Saved list or in a file, from the window.

use std::path::{Path, PathBuf};

use super::*;

/// An empty folder of the test's own.
fn folder(name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("sqz-tab-{name}-{}", std::process::id()));
    std::fs::remove_dir_all(&folder).ok(); // none left from before is as well
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

fn names(shell: &Entity<Shell>, cx: &VisualTestContext) -> Vec<String> {
    shell.read_with(cx, |s, _| {
        s.tabs.iter().map(|t| t.name().to_string()).collect()
    })
}

fn text(shell: &Entity<Shell>, cx: &VisualTestContext) -> String {
    shell.read_with(cx, |s, cx| {
        s.active_tab().unwrap().editor.read(cx).text().to_owned()
    })
}

fn is_changed(shell: &Entity<Shell>, cx: &VisualTestContext) -> bool {
    shell.read_with(cx, |s, _| s.active_tab().unwrap().is_changed())
}

fn disk(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

/// A whole tab, several statements in it, goes to a file and back: ⌘S
/// writes it, a change is marked, and closing one that has some asks.
#[gpui::test]
fn a_tab_is_kept_in_a_file(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(crate::editor::bind_keys);
    let folder = folder("file");
    let path = folder.join("stuck orders.sql");
    let (shell, cx) = work_window(cx, Io::start().unwrap());
    let sql = "SELECT 1;\n\nSELECT 2;\n";
    shell.update_in(cx, |s, window, cx| s.new_tab(sql, window, cx));
    cx.run_until_parked();
    click("save-menu", cx);
    click("save-to-file", cx);
    assert!(cx.did_prompt_for_new_path());
    let there = path.clone();
    cx.simulate_new_path_selection(move |_| Some(there));
    until(cx, "it to be a file", |cx| {
        shell.read_with(cx, |s, _| s.active_tab().unwrap().file().is_some())
    });
    assert_eq!(disk(&path), sql);
    assert_eq!(names(&shell, cx).last().unwrap(), "stuck orders.sql");
    assert!(cx.debug_bounds("tab-changed").is_none());

    // Typed in: marked, and ⌘S writes it there with nothing asked.
    cx.simulate_input("-- mine\n");
    cx.run_until_parked();
    assert!(cx.debug_bounds("tab-changed").is_some());
    cx.simulate_keystrokes("cmd-s");
    until(cx, "it to be written", |cx| !is_changed(&shell, cx));
    let mine = text(&shell, cx);
    assert!(mine.contains("-- mine") && disk(&path) == mine);
    assert!(!cx.did_prompt_for_new_path());

    // Saved again before the first is written: both are this window's own,
    // and nothing else is said to have changed it.
    shell.update_in(cx, |s, window, cx| {
        let editor = Entity::clone(&s.active_tab().unwrap().editor);
        for more in ["-- one\n", "-- two\n"] {
            let text = format!("{}{more}", editor.read(cx).text());
            editor.update(cx, |editor, cx| editor.replace_all(&text, cx));
            s.save_tab(false, window, cx);
        }
    });
    until(cx, "both to be written", |cx| {
        let now = text(&shell, cx);
        now.contains("-- two") && disk(&path) == now
    });
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt() && !is_changed(&shell, cx));

    // Undone by hand to what is kept, it isn't changed.
    cx.simulate_input("x");
    assert!(is_changed(&shell, cx));
    cx.simulate_keystrokes("backspace");
    assert!(!is_changed(&shell, cx));

    // Changed elsewhere and not here: it follows once in front again.
    std::fs::write(&path, "SELECT 'theirs';\r\n").unwrap();
    shell.update(cx, |s, cx| s.read_files_again(cx));
    until(cx, "the file as it is", |cx| {
        text(&shell, cx) == "SELECT 'theirs';\n"
    });
    assert!(!is_changed(&shell, cx));

    // Changed on both sides: never written over unasked.
    cx.simulate_input("-- both\n");
    std::fs::write(&path, "SELECT 'theirs again';").unwrap();
    shell.update(cx, |s, cx| s.read_files_again(cx));
    cx.run_until_parked();
    assert!(text(&shell, cx).contains("-- both"));
    cx.simulate_keystrokes("cmd-s");
    until(cx, "to be asked", |cx| cx.has_pending_prompt());
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert_eq!(disk(&path), "SELECT 'theirs again';");

    // Closing asks too; Cancel keeps it open, Save saves and closes.
    let open = names(&shell, cx).len();
    cx.simulate_keystrokes("cmd-w");
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert_eq!(names(&shell, cx).len(), open);
    cx.simulate_keystrokes("cmd-w");
    cx.simulate_prompt_answer("Save");
    until(cx, "to be asked", |cx| cx.has_pending_prompt());
    cx.simulate_prompt_answer("Replace It");
    until(cx, "it to close", |cx| names(&shell, cx).len() == open - 1);
    assert!(disk(&path).contains("-- both"));
    std::fs::remove_dir_all(folder).unwrap();
}

/// Files opened or dropped each have a tab, one already open is shown, a
/// blank query gives its place, and what can't be opened says why.
#[gpui::test]
fn files_are_opened_and_dropped(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let folder = folder("open");
    let (one, two) = (folder.join("one.sql"), folder.join("two.sql"));
    let csv = folder.join("rows.csv");
    std::fs::write(&one, "SELECT 1").unwrap();
    std::fs::write(&two, "SELECT 2").unwrap();
    std::fs::write(&csv, "a,b").unwrap();
    let (shell, cx) = work_window(cx, Io::start().unwrap());
    shell.update_in(cx, |s, window, cx| s.new_tab("", window, cx));
    let before = names(&shell, cx).len();
    cx.simulate_keystrokes("cmd-shift-o");
    assert!(cx.did_prompt_for_paths());
    let both = vec![one.clone(), two];
    cx.simulate_path_prompt_response(move |_| Some(both));
    until(cx, "both files", |cx| {
        names(&shell, cx).ends_with(&["one.sql".to_owned(), "two.sql".to_owned()])
    });
    // The blank one is gone: two more, one less.
    assert_eq!(names(&shell, cx).len(), before + 1);
    assert_eq!(text(&shell, cx), "SELECT 2");
    let ran = shell.read_with(cx, |s, _| s.active_tab().unwrap().last.is_some());
    assert!(!ran, "opened, never run");

    shell.update_in(cx, |_, window, cx| {
        Shell::files_dropped(&[one, csv, folder.join("gone.sql")], window, cx);
    });
    until(cx, "why not", |cx| cx.has_pending_prompt());
    let (_, why) = cx.pending_prompt().unwrap();
    assert!(why.contains("rows.csv: only .sql") && why.contains("gone.sql: it isn\u{2019}t there"));
    cx.simulate_prompt_answer("OK");
    assert_eq!(text(&shell, cx), "SELECT 1", "shown, not opened again");
    assert_eq!(names(&shell, cx).len(), before + 1);
    std::fs::remove_dir_all(folder).unwrap();
}

/// A window opens again with its file as it was left, what wasn't saved
/// still marked; one kept in Saved is marked the same way.
#[gpui::test]
fn a_file_comes_back_with_the_window(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let folder = folder("back");
    let path = folder.join("back.sql");
    std::fs::write(&path, "SELECT 1").unwrap();
    let local = Local::start(None).unwrap();
    let saved = saved_to(&local, "postgres");
    cx.update(|cx| {
        cx.set_global(Io::start().unwrap());
        cx.set_global(local);
        crate::ai_switch::start(cx);
        crate::shell::bind_keys(cx);
    });
    let (shell, cx) = reopen(&saved, cx);
    let files = [path.clone()];
    shell.update_in(cx, |_, window, cx| Shell::files_dropped(&files, window, cx));
    until(cx, "the file", |cx| {
        names(&shell, cx).last().unwrap() == "back.sql"
    });
    cx.simulate_input("-- not saved\n");
    assert!(is_changed(&shell, cx));

    // Beside it, one kept in the Saved list, then changed.
    shell.update_in(cx, |s, window, cx| s.new_tab("SELECT 3", window, cx));
    let number = shell.read_with(cx, |s, _| s.active_tab().unwrap().number);
    shell.update(cx, |s, cx| {
        s.saved_sql
            .update(cx, |list, cx| list.save(number, "three", "SELECT 3", cx));
    });
    until(cx, "it to be kept", |cx| {
        shell.read_with(cx, |s, _| s.active_tab().unwrap().listed().is_some())
    });
    assert!(!is_changed(&shell, cx));
    cx.simulate_input("4");
    assert!(is_changed(&shell, cx));
    close(shell, cx);

    let (shell, cx) = reopen(&saved, cx);
    let changed: Vec<(String, bool)> = shell.read_with(cx, |s, _| {
        let kept = s.tabs.iter().filter(|tab| tab.kept.is_some());
        kept.map(|tab| (tab.name().to_string(), tab.is_changed()))
            .collect()
    });
    assert_eq!(
        changed,
        [("back.sql".to_owned(), true), ("three".to_owned(), true)]
    );
    shell.read_with(cx, |s, _| {
        assert!(s.tabs.iter().any(|tab| tab.file() == Some(&*path)));
    });
    assert_eq!(disk(&path), "SELECT 1", "never written by itself");
    close(shell, cx);
    std::fs::remove_dir_all(folder).unwrap();
}
