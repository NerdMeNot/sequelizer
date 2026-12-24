//! Optimise in a whole work window: a slow query found, its index tried
//! and undone, run by the person and followed; one written another way
//! and compared; one set aside and brought back.

use std::sync::{Mutex, MutexGuard, PoisonError};

use gpui::{Entity, TestAppContext, VisualTestContext};

use super::{click, open, shop_converse, until};
use crate::db::server_tests::wait;
use crate::io::Io;
use crate::shell::Shell;
use crate::shell::optimise::Optimise;

const REPORT: &str = "SELECT customer, count(*) FROM sales.visits \
                      WHERE to_char(at, 'YYYY-MM') = '2026-03' GROUP BY customer";

/// The statistics are the whole server's: one test at a time.
static ALONE: Mutex<()> = Mutex::new(());

/// The shop's window in Optimise, with a table big enough to be slow and
/// two queries asked of it often.
fn shop_optimise<'a>(
    name: &'static str,
    cx: &'a mut TestAppContext,
) -> (
    MutexGuard<'static, ()>,
    Entity<Shell>,
    Entity<Optimise>,
    &'a mut VisualTestContext,
) {
    // One that failed leaves nothing the next one needs.
    let alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    let (shell, _sent, cx) = shop_converse(name, cx);
    let asked = |sql: &str, times: u32| {
        format!("DO $do$ BEGIN FOR i IN 1..{times} LOOP EXECUTE $q${sql}$q$; END LOOP; END $do$")
    };
    cx.update(|_, cx| {
        let setup = open(cx.global::<Io>(), name);
        for sql in [
            "CREATE EXTENSION pg_stat_statements".to_owned(),
            "CREATE TABLE sales.visits (id int PRIMARY KEY, customer int NOT NULL, \
             at timestamp NOT NULL, note text)"
                .to_owned(),
            "INSERT INTO sales.visits SELECT g, g % 4000, \
             '2026-01-01'::timestamp + g / 170 * interval '1 day', repeat('x', 300) \
             FROM generate_series(1, 60000) g"
                .to_owned(),
            "CREATE INDEX ON sales.visits (at)".to_owned(),
            "ANALYZE sales.visits".to_owned(),
            "SELECT pg_stat_statements_reset()".to_owned(),
            "SET pg_stat_statements.track = 'all'".to_owned(),
            asked("SELECT id, note FROM sales.visits WHERE customer = 7", 200),
            asked(REPORT, 150),
        ] {
            wait(setup.run(&sql, 1)).unwrap();
        }
    });
    click("rail-optimise", cx);
    let view = shell.read_with(cx, |s, _| Entity::clone(&s.optimise.view));
    idle(&view, cx);
    (alone, shell, view, cx)
}

fn idle(view: &Entity<Optimise>, cx: &mut VisualTestContext) {
    until(cx, "Optimise to be done reading", |cx| {
        view.read_with(cx, |view, _| view.idle())
    });
    cx.run_until_parked();
}

fn titles(view: &Entity<Optimise>, cx: &VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, _| view.titles())
}

/// How many indexes `sales.visits` has, valid or not.
fn indexes(database: &str, cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| {
        let asked = open(cx.global::<Io>(), database);
        let sql = "SELECT count(*) FROM pg_index WHERE indrelid = 'sales.visits'::regclass";
        let ran = wait(asked.run(sql, 1)).unwrap();
        format!("{ran:?}")
    })
}

#[gpui::test]
fn an_index_is_found_tried_run_and_followed(cx: &mut TestAppContext) {
    const NAME: &str = "sqz_window_optimise";
    let (_alone, shell, view, cx) = shop_optimise(NAME, cx);
    let found = titles(&view, cx);
    let wanted = "Index visits by customer".to_owned();
    let nth = found.iter().position(|title| *title == wanted);
    let nth = nth.unwrap_or_else(|| panic!("{found:?}"));
    let before = indexes(NAME, cx);

    // Tried where it can be, and undone.
    click(["finding-0", "finding-1", "finding-2"][nth], cx);
    click("try-it", cx);
    idle(&view, cx);
    view.read_with(cx, |view, _| {
        assert_eq!(view.tried(), Some(true), "it helped");
    });
    assert_eq!(indexes(NAME, cx), before, "nothing is left behind");

    // Stopped half way, it is undone too, and says nothing of the kind.
    click("try-it", cx);
    if cx.debug_bounds("trial-stop").is_some() {
        click("trial-stop", cx);
    }
    idle(&view, cx);
    assert_eq!(indexes(NAME, cx), before);

    // Its SQL waits in Query for the person to run it.
    click("open-sql", cx);
    assert!(!shell.read_with(cx, |s, _| s.optimise_shown()));
    assert_eq!(indexes(NAME, cx), before, "opened, not run");
    click("run", cx);
    until(cx, "it to be made and noted", |cx| {
        view.read_with(cx, |view, _| view.counts().0 == 1)
    });
    assert_ne!(indexes(NAME, cx), before);
    click("came-back", cx);
    idle(&view, cx);
    let left = titles(&view, cx);
    assert!(!left.contains(&wanted), "{left:?}");
    click("optimise-done", cx);
    assert!(cx.debug_bounds("made-0").is_some());
}

#[gpui::test]
fn a_finding_is_set_aside_and_brought_back(cx: &mut TestAppContext) {
    let (_alone, _shell, view, cx) = shop_optimise("sqz_window_aside", cx);
    let found = titles(&view, cx);
    click("finding-0", cx);
    click("set-aside", cx);
    cx.simulate_input("only the night job");
    click("set-aside-now", cx);
    until(cx, "it to be set aside", |cx| {
        view.read_with(cx, |view, _| view.counts().1 == 1)
    });
    assert!(!titles(&view, cx).contains(&found[0]));
    // Read again, it stays there.
    click("optimise-to-do", cx);
    click("optimise-refresh", cx);
    idle(&view, cx);
    assert!(!titles(&view, cx).contains(&found[0]));
    click("optimise-aside", cx);
    click("bring-back-0", cx);
    until(cx, "it to be back", |cx| {
        view.read_with(cx, |view, _| view.counts().1 == 0)
    });
    assert_eq!(titles(&view, cx), found);
}

/// A query that hides its column from the index: what the statistics left
/// out is asked for, and both ways are run and their rows held together,
/// from the page and from Query.
#[gpui::test]
fn a_query_written_another_way_is_compared(cx: &mut TestAppContext) {
    let (_alone, shell, view, cx) = shop_optimise("sqz_window_rewrite", cx);
    let hidden = view.read_with(cx, |view, _| view.hiding());
    let Some((at, key)) = hidden else {
        panic!("the report hides its column: {:?}", titles(&view, cx));
    };
    view.update_in(cx, |view, window, cx| {
        view.dev_take("finding", &(at + 1).to_string(), window, cx);
    });
    cx.run_until_parked();
    click("rewrite-open", cx);
    let range = "SELECT customer, count(*) FROM sales.visits WHERE at >= to_date($2, $1) \
                 AND at < to_date($2, $1) + interval '1 month' GROUP BY customer";
    let active = shell.read_with(cx, |s, _| Entity::clone(&s.tabs[s.active].editor));
    active.update(cx, |editor, cx| editor.replace_all(range, cx));
    cx.run_until_parked();
    click("optimise-query", cx);
    until(cx, "what $1 stands for to be asked", |cx| {
        cx.debug_bounds("asking-values").is_some()
    });
    assert!(cx.debug_bounds("go-on").is_some());
    view.update(cx, |view, cx| view.say("1=YYYY-MM", cx));
    idle(&view, cx);
    let agreed = |cx: &VisualTestContext| view.read_with(cx, |view, _| view.agreed(&key));
    let (same, of) = agreed(cx).expect("compared");
    assert!(of > 0 && same == of, "{same} of {of}");
    assert!(cx.debug_bounds("compared").is_some());

    // Other rows: said, and what `$1` stands for isn't asked again.
    let wrong = range.replace("1 month", "2 days");
    active.update(cx, |editor, cx| editor.replace_all(&wrong, cx));
    cx.run_until_parked();
    click("optimise-query", cx);
    idle(&view, cx);
    let (same, of) = agreed(cx).expect("compared");
    assert!(same < of, "{same} of {of}");
}

/// Any query can be checked from where it is written, without running it.
#[gpui::test]
fn a_query_is_checked_where_it_is_written(cx: &mut TestAppContext) {
    let (_alone, shell, view, cx) = shop_optimise("sqz_window_check", cx);
    cx.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.new_tab("SELECT * FROM sales.visits WHERE note = 'y'", window, cx);
        });
    });
    cx.run_until_parked();
    click("optimise-query", cx);
    until(cx, "what it found", |cx| {
        cx.debug_bounds("check-look-0").is_some()
    });
    click("check-look-0", cx);
    assert!(shell.read_with(cx, |s, _| s.optimise_shown()));
    assert!(cx.debug_bounds("try-it").is_some());
    assert_eq!(view.read_with(cx, |view, _| view.counts()), (0, 0));
}
