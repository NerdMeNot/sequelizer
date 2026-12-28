//! Questions in a whole work window: kept from Query, a table and a
//! conversation without leaving them, built by picking, and changed.

use gpui::{Entity, TestAppContext, VisualTestContext};
use sequelizer_engine::chart::Chart;
use sequelizer_engine::question::CameFrom;

use super::{asks, click, open, saved_to, shop_converse, until, wait};
use crate::io::Io;
use crate::local::Local;
use crate::shell::Shell;
use crate::shell::questions::Questions;

fn questions(shell: &Entity<Shell>, cx: &VisualTestContext) -> Entity<Questions> {
    shell.read_with(cx, |s, _| Entity::clone(&s.questions.view))
}

/// The rows of the question on its page, once they are read.
fn answer(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Vec<Vec<String>> {
    let view = questions(shell, cx);
    until(cx, "the answer", |cx| {
        view.read_with(cx, |view, _| view.reads().is_some())
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| view.reads().unwrap().1)
}

/// A query is kept where it was written, its value a filter from then on;
/// changing its SQL makes it another query again.
#[gpui::test]
fn a_query_is_kept_as_a_question_in_place(cx: &mut TestAppContext) {
    cx.update(crate::editor::bind_keys);
    let (shell, _sent, cx) = shop_converse("sqz_window_q_query", cx);
    let sql = "SELECT status, count(*) AS refunds FROM sales.refunds\n\
               WHERE amount >= 10.5 GROUP BY 1 ORDER BY 1";
    cx.update(|window, cx| shell.update(cx, |s, cx| s.new_tab(sql, window, cx)));
    cx.run_until_parked();
    click("run", cx);
    until(cx, "its rows", |cx| {
        shell.read_with(cx, |s, cx| {
            let tab = s.active_tab().unwrap();
            tab.running.is_none() && tab.shown().read(cx).columns().is_some()
        })
    });
    let kept =
        |cx: &VisualTestContext| shell.read_with(cx, |s, _| s.active_tab()?.question.clone());
    click("save-menu", cx);
    click("save-question", cx);
    // Its rows named it: "Refunds by status".
    click("sheet-save", cx);
    until(cx, "it to be kept", |cx| kept(cx).is_some());
    shell.read_with(cx, |s, cx| {
        assert!(!s.questions_shown(), "still where it was written");
        assert_eq!(s.saved_sql.read(cx).questions().len(), 1);
    });

    // Its button leads to it now; the value it had is what it starts at.
    click("save-question", cx);
    assert!(shell.read_with(cx, |s, _| s.questions_shown()));
    let rows = answer(&shell, cx);
    // 10.5 to 20.5, but the two tests: nine rows, by status.
    assert_eq!(rows.len(), 3);
    let view = questions(&shell, cx);
    view.read_with(cx, |view, _| {
        let question = &view.all()[0];
        assert_eq!(&*question.name, "Refunds by status");
        assert_eq!(question.came, CameFrom::Query);
        assert_eq!(question.look.chart, Chart::Bars);
    });
    assert!(cx.debug_bounds("pill-at_least").is_some());
    view.update_in(cx, |view, window, cx| {
        view.dev_take("set", "at_least=20", window, cx);
    });
    until(cx, "fewer rows", |cx| {
        view.read_with(cx, |view, _| {
            view.reads().is_some_and(|(_, rows)| rows.len() == 1)
        })
    });

    // Typed over, the tab offers the question what was changed, which has
    // none of it until then; taken back, there is nothing to offer.
    cx.update(|window, cx| shell.update(cx, |s, cx| s.show_tab(s.active, window, cx)));
    cx.run_until_parked();
    cx.simulate_input(" ");
    assert!(kept(cx).unwrap().changed);
    view.read_with(cx, |view, _| {
        let asks = view.in_use(view.all()[0].id).unwrap();
        assert!(!asks.ends_with(' '), "{asks}");
    });
    cx.simulate_keystrokes("cmd-z");
    cx.run_until_parked();
    assert!(!kept(cx).unwrap().changed);
}

/// Another value picked while the first is still being worked out: the
/// server stops on that one, and the answer is the last asked for.
#[gpui::test]
fn the_last_value_picked_is_the_one_answered(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_converse("sqz_window_q_last", cx);
    click("rail-questions", cx);
    let view = questions(&shell, cx);
    let take = |what: &str, of: &str, cx: &mut VisualTestContext| {
        view.update_in(cx, |view, window, cx| view.dev_take(what, of, window, cx));
        cx.run_until_parked();
    };
    let sql = "SELECT :wait AS waited FROM pg_sleep(CASE :wait WHEN 'long' THEN 60 ELSE 0 END)";
    take("write", sql, cx);
    take("set", "wait=short", cx);
    answer(&shell, cx);
    take("set", "wait=long", cx);
    // It is on the server by now, and would be for a minute.
    let io = cx.read(|cx| open(cx.global::<Io>(), "sqz_window_q_last"));
    let asked = "SELECT 1 FROM pg_stat_activity WHERE wait_event = 'PgSleep' \
                 AND datname = current_database()";
    let going = || wait(io.read_only_rows(asked, 1)).unwrap().1.rows() > 0;
    until(cx, "the slow one to run", |_| going());
    take("set", "wait=last", cx);
    until(cx, "the last one's answer", |cx| {
        view.read_with(cx, |view, _| {
            let rows = view.reads().map(|(_, rows)| rows);
            rows.is_some_and(|rows| rows.first().is_some_and(|r| r[0] == "last"))
        })
    });
    assert!(!going(), "nobody waits for the slow one any more");
}

/// A table's rows, filtered, are kept as a question that can still be
/// changed by picking; other filters are other rows.
#[gpui::test]
fn a_tables_rows_are_kept_as_they_are_filtered(cx: &mut TestAppContext) {
    use sequelizer_engine::filter::{Filter, Test};
    let (shell, _sent, cx) = shop_converse("sqz_window_q_table", cx);
    cx.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let table = sequelizer_engine::ObjectKind::Table;
            s.open_object("sales", "refunds", table, true, true, window, cx);
        });
    });
    until(cx, "its columns", |cx| {
        cx.debug_bounds("sub-Data").is_some()
    });
    click("sub-Data", cx);
    let filter = |value: &str| Filter {
        column: "status".into(),
        type_name: "integer".into(),
        test: Test::Equals(value.into()),
    };
    let table = shell.read_with(cx, |s, _| {
        let object = s.active_tab().unwrap().object.as_ref().unwrap();
        Entity::clone(object.table().unwrap())
    });
    table.update(cx, |view, cx| view.add_filters(vec![filter("9")], cx));
    until(cx, "Data's bar", |cx| {
        cx.debug_bounds("keep-data").is_some()
    });
    click("keep-data", cx);
    click("sheet-save", cx);
    until(cx, "it to be kept", |cx| {
        table.read_with(cx, |view, _| view.question().is_some())
    });
    click("keep-data", cx);
    let rows = answer(&shell, cx);
    assert_eq!(rows.len(), 2, "the two tests, whole: {rows:?}");
    assert_eq!(rows[0].len(), 4);
    let view = questions(&shell, cx);
    view.read_with(cx, |view, _| {
        assert_eq!(&*view.all()[0].name, "Refunds");
        assert_eq!(view.all()[0].came, CameFrom::Explorer);
        assert_eq!(view.reads().unwrap().0, Chart::Table);
    });

    table.update(cx, |view, cx| view.add_filters(vec![filter("1")], cx));
    cx.run_until_parked();
    assert!(table.read_with(cx, |view, _| view.question().is_none()));
}

/// A table's heading pressed puts its rows in that order, on the server;
/// pressed on, the other way and back. A column that has no order leaves
/// the rows as they were and says so. A cell's menu keeps its rows only.
#[gpui::test]
fn a_heading_orders_a_tables_rows_and_a_cell_filters_them(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_converse("sqz_window_order", cx);
    let admin = cx.read(|cx| open(cx.global::<Io>(), "sqz_window_order"));
    for sql in [
        "CREATE TABLE sales.bags (id int PRIMARY KEY, size int, raw json)",
        "INSERT INTO sales.bags SELECT g, g % 300, '{}' FROM generate_series(1, 900) g",
    ] {
        wait(admin.run(sql, 1)).unwrap();
    }
    cx.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let table = sequelizer_engine::ObjectKind::Table;
            s.open_object("sales", "bags", table, true, true, window, cx);
        });
    });
    until(cx, "its columns", |cx| {
        cx.debug_bounds("sub-Data").is_some()
    });
    click("sub-Data", cx);
    let grid = shell.read_with(cx, |s, _| Entity::clone(&s.active_tab().unwrap().results));
    let top = |cx: &mut VisualTestContext| {
        let cell = |column| {
            grid.read_with(cx, |g, _| {
                let (value, _) = g.cell(0, column)?;
                g.centres(0, column)?;
                value.map(str::to_owned)
            })
        };
        cell(0)
            .zip(cell(1))
            .map(|(id, size)| format!("{id}/{size}"))
    };
    let press = |column: usize, cx: &mut VisualTestContext| {
        let (_, heading) = grid.read_with(cx, |g, _| g.centres(0, column)).unwrap();
        cx.simulate_click(heading, gpui::Modifiers::none());
    };
    until(cx, "the rows", |cx| top(cx).as_deref() == Some("1/1"));
    press(1, cx);
    until(cx, "the least first", |cx| {
        top(cx).as_deref() == Some("300/0")
    });
    press(1, cx);
    until(cx, "the most first", |cx| {
        top(cx).as_deref() == Some("299/299")
    });

    press(2, cx);
    until(cx, "why not", |cx| {
        grid.read_with(cx, |g, _| {
            g.summary()
                .is_some_and(|said| said.text.contains("Not sorted"))
        })
    });
    assert_eq!(top(cx).as_deref(), Some("299/299"), "the rows stay");

    let (cell, _) = grid.read_with(cx, |g, _| g.centres(0, 1)).unwrap();
    cx.simulate_mouse_down(cell, gpui::MouseButton::Right, gpui::Modifiers::none());
    cx.simulate_mouse_up(cell, gpui::MouseButton::Right, gpui::Modifiers::none());
    cx.run_until_parked();
    click("menu-only", cx);
    until(cx, "only those", |cx| {
        grid.read_with(cx, |g, _| g.cell(3, 0).is_none() && g.cell(2, 0).is_some())
    });
    assert_eq!(top(cx).as_deref(), Some("299/299"), "still in its order");
    press(1, cx);
    until(cx, "the table's own order", |cx| {
        grid.read_with(cx, |g, _| g.order().is_none())
    });

    // A statement's rows, all of them here, are put in order here; one with
    // more to read says how to.
    for (sql, last) in [("ORDER BY id LIMIT 3", Some("3")), ("ORDER BY id", None)] {
        shell.update_in(cx, |s, window, cx| {
            s.new_tab(&format!("SELECT id FROM sales.bags {sql}"), window, cx);
        });
        cx.dispatch_action(crate::editor::RunAll);
        let grid = shell.read_with(cx, |s, _| Entity::clone(&s.active_tab().unwrap().results));
        let first = |cx: &mut VisualTestContext| {
            grid.read_with(cx, |g, _| {
                let (value, _) = g.cell(0, 0)?;
                g.centres(0, 0)
                    .map(|(_, heading)| (value.map(str::to_owned), heading))
            })
        };
        until(cx, "its rows", |cx| first(cx).is_some());
        let (_, heading) = first(cx).unwrap();
        for _ in 0..2 {
            cx.simulate_click(heading, gpui::Modifiers::none());
            cx.run_until_parked();
        }
        assert_eq!(first(cx).unwrap().0.as_deref(), last.or(Some("1")));
        let said = grid.read_with(cx, |g, _| g.summary().unwrap().text);
        assert_eq!(said.contains("ORDER BY id"), last.is_none(), "{said}");
    }
}

/// One is built by picking: grouped, summed, filtered for now, the filter
/// kept, and what it asked before brought back.
#[gpui::test]
fn a_question_is_built_by_picking_and_goes_back_a_version(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_converse("sqz_window_q_build", cx);
    click("rail-questions", cx);
    let view = questions(&shell, cx);
    let takes = |steps: &[(&str, &str)], cx: &mut VisualTestContext| {
        for (what, of) in steps {
            view.update_in(cx, |view, window, cx| view.dev_take(what, of, window, cx));
            cx.run_until_parked();
        }
    };
    takes(&[("table", "sales.refunds")], cx);
    assert_eq!(answer(&shell, cx), [["20"]]);
    takes(
        &[
            ("each", ""),
            ("pick", "status"),
            ("show", ""),
            ("sum", "rows"),
        ],
        cx,
    );
    until(cx, "them by status", |cx| {
        view.read_with(cx, |view, _| {
            view.reads().is_some_and(|(_, rows)| rows.len() == 3)
        })
    });
    click("question-save", cx);
    // A name was suggested: "Refunds by status".
    click("sheet-save", cx);
    until(cx, "it to be kept", |cx| {
        view.read_with(cx, |view, _| view.shown().is_some())
    });
    view.read_with(cx, |view, _| {
        assert_eq!(&*view.all()[0].name, "Refunds by status");
    });

    // A filter for now changes nothing kept, until it is.
    answer(&shell, cx);
    takes(&[("extra", ""), ("pick", "status"), ("common", "9")], cx);
    takes(&[("apply", "")], cx);
    until(cx, "only the tests", |cx| {
        view.read_with(cx, |view, _| {
            view.reads().is_some_and(|(_, rows)| rows.len() == 1)
        })
    });
    click("extras-keep", cx);
    until(cx, "another version", |cx| {
        view.read_with(cx, |view, _| view.versions_kept() == 2)
    });
    assert!(cx.debug_bounds("pill-status").is_some());
    takes(&[("versions", "")], cx);
    click("use-version-1", cx);
    until(cx, "what it asked first", |cx| {
        view.read_with(cx, |view, _| {
            view.versions_kept() == 3 && view.reads().is_some_and(|(_, rows)| rows.len() == 3)
        })
    });
}

/// An answer in a conversation is kept there, and its question leads back.
#[gpui::test]
fn an_answer_is_kept_as_a_question_and_leads_back(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_converse("sqz_window_q_answer", cx);
    asks(&shell, "How much sales?", cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    until(cx, "the query", |cx| {
        assistant.read_with(cx, |a, _| !a.busy())
    });
    assistant.update(cx, crate::shell::assistant::Assistant::run_asked);
    until(cx, "its card", |cx| cx.debug_bounds("ask-keep-0").is_some());
    until(cx, "the end", |cx| {
        assistant.read_with(cx, |a, _| !a.busy())
    });
    click("ask-keep-0", cx);
    click("sheet-save", cx);
    let view = questions(&shell, cx);
    until(cx, "it to be kept", |cx| {
        view.read_with(cx, |view, _| view.all().len() == 1)
    });
    cx.run_until_parked();
    assert!(shell.read_with(cx, |s, _| s.converse_shown()));
    click("ask-keep-0", cx);
    answer(&shell, cx);
    assert!(cx.debug_bounds("came-from").is_some());
    click("came-back", cx);
    assert!(shell.read_with(cx, |s, _| s.converse_shown()));
}

/// What is kept about a table is named at its foot and opens from there;
/// opened, it is under Explorer's list as used lately.
#[gpui::test]
fn a_table_names_what_uses_it_and_the_list_what_was_opened_lately(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_converse("sqz_window_q_uses", cx);
    let table = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            shell.update(cx, |s, cx| {
                let table = sequelizer_engine::ObjectKind::Table;
                s.open_object("sales", "refunds", table, true, true, window, cx);
            });
        });
    };
    table(cx);
    until(cx, "Data", |cx| cx.debug_bounds("sub-Data").is_some());
    assert!(
        cx.debug_bounds("used-by-questions").is_none(),
        "nothing yet"
    );
    assert!(cx.debug_bounds("used-lately-0").is_none());
    click("sub-Data", cx);
    until(cx, "Data's bar", |cx| {
        cx.debug_bounds("keep-data").is_some()
    });
    click("keep-data", cx);
    click("sheet-save", cx);
    until(cx, "it at the foot", |cx| {
        cx.debug_bounds("used-by-questions").is_some()
    });
    assert!(cx.debug_bounds("used-by-dashboards").is_none());
    assert!(
        cx.debug_bounds("used-lately-0").is_none(),
        "saved, not opened"
    );

    click("used-by-questions", cx);
    click("used-by-0", cx);
    assert!(shell.read_with(cx, |s, _| s.questions_shown()));
    answer(&shell, cx);
    table(cx);
    until(cx, "it under the list", |cx| {
        cx.debug_bounds("used-lately-0").is_some()
    });
    click("used-lately-0", cx);
    assert!(shell.read_with(cx, |s, _| s.questions_shown()));
}

/// The tab of a table or a view dropped since says so and leads to the
/// database's page.
#[gpui::test]
fn a_dropped_objects_tab_leads_to_the_databases_page(cx: &mut TestAppContext) {
    use sequelizer_engine::ObjectKind;
    let (shell, _sent, cx) = shop_converse("sqz_window_q_gone", cx);
    for kind in [ObjectKind::Table, ObjectKind::View] {
        cx.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.open_object("sales", "dropped", kind, true, true, window, cx);
            });
        });
        until(cx, "it is said", |cx| {
            cx.debug_bounds("gone-back").is_some()
        });
        click("gone-back", cx);
        assert_eq!(super::own_pages(&shell, cx), (1, true), "{kind:?}");
    }
}

/// A question that reads a column this environment doesn't have says so,
/// names where it is, and leads there; once the column is here, it is
/// answered with nothing to change. One refused for anything else says
/// what the server said.
#[gpui::test]
fn a_question_whose_column_isnt_here_says_where_it_is(cx: &mut TestAppContext) {
    use sequelizer_context::{Catalog, Column, Name, Table};
    use sequelizer_engine::question::Asks;
    use sequelizer_store::{Joining, NewQuestion, Scope};

    let (shell, _sent, cx) = shop_converse("sqz_window_q_absent", cx);
    let there = "sqz_window_q_absent_there";
    let group = shell.read_with(cx, |s, _| s.saved.as_ref().unwrap().group.id);
    let other = cx.read(|cx| saved_to(cx.global::<Local>(), there).id);
    wait(cx.read(|cx| {
        cx.global::<Local>().ask(move |store| {
            let all = store.environments().unwrap();
            let production = all.iter().find(|e| e.is_protected()).unwrap().id;
            store.move_connection(other, production).unwrap();
            store
                .move_to_group(other, Joining::Group(group), false)
                .unwrap();
            let columns = ["id", "status", "approved_by"].map(|c| Column::new(c, "integer"));
            let table = Table::new(Name::new("sales", "refunds"), columns.to_vec());
            let read = Scope {
                connection: there,
                database: there,
            };
            let at = std::time::SystemTime::now();
            store
                .note_catalog(read, "print", &Catalog::new(vec![table]), at)
                .unwrap();
        })
    }))
    .unwrap();
    let view = questions(&shell, cx);
    let ask = |name: &str, sql: &str, cx: &mut VisualTestContext| {
        let new = NewQuestion {
            name: name.into(),
            asks: Asks {
                sql: sql.into(),
                ..Asks::default()
            },
            ..NewQuestion::default()
        };
        view.update(cx, |view, cx| view.save_new(new, |_, _, _| {}, cx));
        until(cx, "it kept", |cx| {
            view.read_with(cx, |view, _| view.all().iter().any(|q| *q.name == *name))
        });
        let id = view.read_with(cx, |view, _| {
            view.all().iter().find(|q| *q.name == *name).unwrap().id
        });
        cx.update(|window, cx| shell.update(cx, |s, cx| s.show_question(id, window, cx)));
    };
    ask(
        "Waiting",
        "SELECT id FROM sales.refunds WHERE approved_by IS NULL",
        cx,
    );
    until(cx, "where the column is", |cx| {
        cx.debug_bounds("absent-there").is_some()
    });

    let io = cx.read(|cx| open(cx.global::<Io>(), "sqz_window_q_absent"));
    wait(io.run("ALTER TABLE sales.refunds ADD approved_by int", 1)).unwrap();
    click("absent-again", cx);
    assert_eq!(answer(&shell, cx).len(), 20);

    ask(
        "Broken",
        "SELECT id FROM sales.refunds WHERE nowhere = 1",
        cx,
    );
    until(cx, "the server's reason", |cx| {
        view.read_with(cx, |view, _| view.failed().is_some())
    });
    assert!(cx.debug_bounds("question-absent").is_none());
}

/// A bar pressed is looked into: its rows, told apart by another column,
/// and back each time to the answer it was pressed on.
#[gpui::test]
fn an_answer_is_looked_into_and_gone_back_from(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_converse("sqz_window_q_closer", cx);
    click("rail-questions", cx);
    let view = questions(&shell, cx);
    let by_status = "SELECT status, count(*) AS refunds FROM sales.refunds \
                     GROUP BY 1 ORDER BY 1";
    super::dashboards::keep_drawn(&view, by_status, "By status", cx);
    let whole = answer(&shell, cx);
    let looking = |cx: &VisualTestContext| view.read_with(cx, |view, _| view.is_looking_into());

    // The first bar's rows are as many as it said.
    click("mark-0-0", cx);
    click("offer-0-0", cx);
    assert!(looking(cx));
    let rows = answer(&shell, cx);
    let (status, count) = (&whole[0][0], &whole[0][1]);
    assert_eq!(rows.len().to_string(), *count);
    assert!(rows.iter().any(|row| row.contains(status)));

    // A column of theirs in another order, on the server.
    click("head-0", cx);
    click("offer-0-1", cx);
    let sorted = answer(&shell, cx);
    let mut ids: Vec<i64> = rows.iter().map(|row| row[0].parse().unwrap()).collect();
    ids.sort_unstable();
    ids.reverse();
    let now: Vec<i64> = sorted.iter().map(|row| row[0].parse().unwrap()).collect();
    assert_eq!(now, ids);

    // Then how many of each, and all the way back.
    click("head-0", cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(looking(cx), "esc closes the menu first");
    click("closer-back", cx);
    assert!(!looking(cx));
    assert_eq!(answer(&shell, cx), whole, "as it was left");

    // Only one value, for now: a filter like any other.
    click("mark-0-0", cx);
    click("offer-1-0", cx);
    assert_eq!(answer(&shell, cx).len(), 1);
    assert!(!looking(cx));
}

/// The page of questions shows each one's answer: a small one is read as
/// it comes into view, one that needs a value says so.
#[gpui::test]
fn questions_show_their_answers_on_cards(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_converse("sqz_window_q_cards", cx);
    let view = questions(&shell, cx);
    click("rail-questions", cx);
    let by = "SELECT status, count(*) FROM sales.refunds GROUP BY 1 ORDER BY 1";
    super::dashboards::keep(&view, by, "By status", cx);
    let needs = "SELECT count(*) FROM sales.refunds WHERE note = :note";
    super::dashboards::keep(&view, needs, "Noted", cx);
    view.update_in(cx, |view, window, cx| view.dev_take("home", "", window, cx));
    until(cx, "both cards", |cx| {
        view.read_with(cx, |view, _| {
            view.all().iter().all(|q| view.previewed(q.id).is_some())
        })
    });
    let shown = view.read_with(cx, |view, _| {
        let all = view.all().iter();
        all.map(|q| (q.name.to_string(), view.previewed(q.id)))
            .collect::<Vec<_>>()
    });
    assert_eq!(
        shown,
        [
            ("By status".to_owned(), Some(true)),
            ("Noted".to_owned(), Some(false)),
        ]
    );
    // A card opens its question.
    click("question-By status", cx);
    until(cx, "its answer", |cx| {
        view.read_with(cx, |view, _| view.reads().is_some())
    });
}

/// A result of a few narrow columns has its chart beside it, from the rows
/// here; a wide one doesn't, and hidden it stays away.
#[gpui::test]
fn narrow_rows_have_their_chart_beside_them(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_converse("sqz_window_beside", cx);
    let run = |sql: &'static str, cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            shell.update(cx, |s, cx| s.new_tab(sql, window, cx));
        });
        cx.run_until_parked();
        click("run", cx);
        until(cx, "its rows", |cx| {
            shell.read_with(cx, |s, cx| {
                let tab = s.active_tab().unwrap();
                tab.running.is_none() && tab.results.read(cx).row_count().is_some()
            })
        });
        cx.run_until_parked();
    };
    let by = "SELECT status::text, sum(amount) FROM sales.refunds GROUP BY 1 ORDER BY 1";
    run(by, cx);
    assert!(cx.debug_bounds("chart-beside").is_some());
    click("chart-beside-toggle", cx);
    assert!(cx.debug_bounds("chart-beside").is_none());
    click("chart-beside-toggle", cx);
    assert!(cx.debug_bounds("chart-beside").is_some());

    run("SELECT * FROM sales.refunds", cx);
    assert!(
        cx.debug_bounds("chart-beside").is_none(),
        "records aren't a chart"
    );
}

/// Rows of two things crossed are turned: a figure is pressed as its row's
/// own cell is, and how it is turned is kept with the question.
#[gpui::test]
fn a_question_is_a_pivot_table(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_converse("sqz_window_q_pivot", cx);
    click("rail-questions", cx);
    let view = questions(&shell, cx);
    let crossed = "SELECT 'status ' || status AS status, 'kind ' || id % 2 AS kind, \
                   count(*) AS refunds FROM sales.refunds GROUP BY 1, 2 ORDER BY 1, 2";
    super::dashboards::keep_drawn(&view, crossed, "Crossed", cx);
    // Kept, it is read again.
    answer(&shell, cx);
    view.update_in(cx, |view, window, cx| {
        view.dev_take("look", "", window, cx);
    });
    cx.run_until_parked();
    click("chart-pivot", cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.reads().unwrap().0),
        Chart::Pivot
    );
    assert!(cx.debug_bounds("pivot").is_some());
    // Status runs down unless it is asked across.
    click("pivot-across-0", cx);
    until(cx, "how it is turned to be kept", |cx| {
        view.read_with(cx, |view, _| {
            view.all()[0].look.turn.across.as_deref() == Some("status")
        })
    });
    view.update_in(cx, |view, window, cx| {
        view.dev_take("done", "", window, cx);
    });
    cx.run_until_parked();
    // A crossing's rows are looked into as the row's own.
    click("cell-0-2", cx);
    click("offer-0-0", cx);
    assert!(view.read_with(cx, |view, _| view.is_looking_into()));
}
