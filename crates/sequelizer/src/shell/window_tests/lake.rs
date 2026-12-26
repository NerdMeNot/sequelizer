//! A lake in a whole work window: how the database that lists it is
//! doing, on its page and on the rail.

use std::sync::Arc;

use gpui::{Entity, TestAppContext, VisualTestContext};
use sequelizer_engine::lake::{LakeCatalog, LakePlace};
use sequelizer_engine::{AiAccess, Engine, Surface, TlsMode};
use sequelizer_store::{ConnectionSettings, Joining, PasswordFrom};

use super::{click, open, target, until};
use crate::db::server_tests::wait;
use crate::db::{Credentials, LakeTarget, Password};
use crate::io::Io;
use crate::local::Local;
use crate::shell::Shell;
use crate::windows::{self, Opening};

const DATABASE: &str = "sqz_window_lake";

#[gpui::test]
fn the_catalogs_server_is_watched_and_leads_to_monitor(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let io = Io::start().unwrap();
    let admin = open(&io, "postgres");
    for sql in [
        format!("DROP DATABASE IF EXISTS {DATABASE} WITH (FORCE)"),
        format!("CREATE DATABASE {DATABASE}"),
    ] {
        wait(admin.run(&sql, 1)).unwrap();
    }
    let files = std::env::temp_dir().join(format!("sqz-window-lake-{}", std::process::id()));
    std::fs::create_dir_all(&files).unwrap();
    let place = LakePlace {
        catalog: LakeCatalog::Postgres { schema: None },
    };
    let to = target();
    let local = Local::start(None).unwrap();
    let kept = place.clone();
    let (host, port, user) = (to.host.clone(), to.port, to.user.clone());
    let saved = wait(local.ask(move |store| {
        let environment = store.environments().unwrap().first().unwrap().id;
        store
            .save_connection(
                None,
                &ConnectionSettings {
                    name: "the lake",
                    engine: Engine::DuckLake,
                    host: &host,
                    port,
                    database: DATABASE,
                    user: &user,
                    tls: TlsMode::Off,
                    environment,
                    ai_access: AiAccess::SuggestOnly,
                    route: None,
                    joining: Joining::New("the lake"),
                    replica: false,
                    password: &PasswordFrom::Ask,
                    lake: Some(&kept),
                    file: None,
                    keys: None,
                },
            )
            .unwrap();
        store.connections().unwrap().pop().unwrap()
    }))
    .unwrap();
    cx.update(|cx| {
        cx.set_global(io);
        cx.set_global(local);
        crate::ai_switch::start(cx);
        crate::shell::bind_keys(cx);
        windows::start(cx);
    });
    let mut target = to;
    target.database = DATABASE.into();
    target.lake = Some(Arc::new(LakeTarget {
        make: Some(format!("{}/", files.display()).into()),
        ..LakeTarget::from(&place)
    }));
    let opening = Opening::Connect {
        target: Box::new(target),
        credentials: Box::new(Credentials::password(Password::Given("sqz".into()))),
        label: DATABASE.into(),
        saved: Some(saved),
    };
    let (shell, cx) = cx.add_window_view(|window, cx| Shell::new(opening, window, cx));
    until(cx, "the lake", |cx| cx.debug_bounds("rail-lake").is_some());
    until(cx, "to know it is watched", |cx| {
        shell.read_with(cx, |shell, _| shell.is_watched())
    });
    assert!(cx.debug_bounds("rail-trouble").is_none());

    its_first_table_is_made(&shell, cx);

    // What the minute's read finds is said on the rail; looking at the
    // catalog reads it again, and it is over.
    shell.update(cx, Shell::show_trouble);
    cx.run_until_parked();
    assert!(cx.debug_bounds("rail-trouble").is_some());
    click("rail-lake", cx);
    assert_eq!(shell.read_with(cx, |s, _| s.surface), Surface::Lake);
    until(cx, "its page", |cx| {
        cx.debug_bounds("lake-catalog").is_some()
    });
    click("lake-catalog", cx);
    let listed = shell.read_with(cx, |s, cx| Entity::clone(&s.lake.view.read(cx).listed));
    until(cx, "the catalog", |cx| {
        listed.read_with(cx, |view, _| view.now().is_some())
    });
    assert!(cx.debug_bounds("rail-trouble").is_none());
    listed.read_with(cx, |view, _| {
        let now = view.now().unwrap();
        let server = now.server.as_ref().unwrap();
        let trouble = server.trouble.unwrap();
        assert!(trouble.connections > 0 && trouble.allowed > trouble.connections);
        assert!(now.bytes > 0 && !now.parts.is_empty());
    });

    // Nobody saved its server yet: the form for it, never its password.
    let before = cx.windows().len();
    click("catalog-open", cx);
    until(cx, "the form", |cx| cx.windows().len() > before);

    drop(shell);
    std::fs::remove_dir_all(&files).ok();
}

/// The table an empty lake offers to start with is one it can keep.
fn its_first_table_is_made(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    until(cx, "the lake open", |cx| {
        shell.read_with(cx, |shell, _| shell.connection().is_some())
    });
    shell.read_with(cx, |shell, _| {
        let lake = shell.connection().unwrap();
        let first = crate::db::first_table_sql(lake.capabilities().dialect);
        wait(lake.run(first.trim_end().trim_end_matches(';'), 1)).unwrap();
    });
}
