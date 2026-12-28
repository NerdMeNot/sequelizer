//! Which tab a table or a view opens on: its columns, or its rows. It is
//! the one the person pressed last, on whichever table, so somebody going
//! from table to table for their rows presses once each. Kept in
//! Sequelizer's own file for the next time.
//!
//! A table still reads no row until its rows are what is asked for.

use gpui::{App, BorrowAppContext as _, Global};

use crate::local::Local;

/// Where the choice is kept.
const KEY: &str = "table.opens";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum OpensOn {
    #[default]
    Structure,
    Data,
}

impl Global for OpensOn {}

impl OpensOn {
    const fn key(self) -> &'static str {
        match self {
            Self::Structure => "structure",
            Self::Data => "data",
        }
    }
}

/// Reads what was pressed last time.
pub(super) fn start(cx: &App) {
    let reading = cx
        .global::<Local>()
        .ask(|store| store.setting(KEY).ok().flatten());
    cx.spawn(async move |cx| {
        let read = reading.await.flatten();
        cx.update(|cx| {
            // One pressed meanwhile is newer.
            if read.as_deref() == Some(OpensOn::Data.key()) && !cx.has_global::<OpensOn>() {
                cx.set_global(OpensOn::Data);
            }
        });
    })
    .detach();
}

/// The tab the next one opens on.
pub(super) fn opens_on(cx: &App) -> OpensOn {
    cx.try_global::<OpensOn>().copied().unwrap_or_default()
}

/// The person pressed `on`: the next table opens there too.
pub(super) fn pressed(on: OpensOn, cx: &mut App) {
    if opens_on(cx) == on {
        return;
    }
    cx.update_default_global::<OpensOn, _>(|now, _| *now = on);
    // Benches draw a table with no file of ours open.
    if let Some(local) = cx.try_global::<Local>() {
        let keeping = local.ask(move |store| store.set_setting(KEY, on.key()));
        cx.spawn(async move |_| {
            // Not kept, it only opens on Structure next time.
            keeping.await;
        })
        .detach();
    }
}
