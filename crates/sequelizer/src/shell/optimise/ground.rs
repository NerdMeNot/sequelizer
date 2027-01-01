//! Where a change is tried: the environment nearest this one that nobody
//! depends on, over a connection of its own, opened for the trial and
//! closed with it.

use gpui::{App, SharedString};
use sequelizer_store::SavedConnection;

use crate::db::{Connection, Credentials};
use crate::io::Io;
use crate::shell::assistant::Place;
use crate::windows;

/// An environment changes may be tried on.
#[derive(Debug, Clone)]
pub(super) struct Ground {
    pub name: SharedString,
    /// The saved connection it is; none for this window's, when that
    /// isn't saved.
    pub saved: Option<Box<SavedConnection>>,
    here: bool,
}

/// Here, where this environment isn't protected; else the nearest one of
/// the database's that isn't, `siblings` being in pipeline order.
pub(super) fn ground(place: &Place, siblings: &[SavedConnection]) -> Option<Ground> {
    // The trial's own copies: it outlives this borrow of the window.
    let open = place.environment.as_ref().filter(|e| !e.is_protected());
    if let Some(environment) = open {
        return Some(Ground {
            name: environment.name.to_string().into(),
            saved: place.saved.clone().map(Box::new),
            here: true,
        });
    }
    // The others are of the connection's own database: on another one of
    // its server, none of them is the same.
    let own = place.saved.as_ref();
    let here = own
        .filter(|saved| saved.database == place.database)
        .map(|saved| saved.id)?;
    let at = siblings.iter().position(|s| s.id == here)?;
    let (_, nearest) = siblings
        .iter()
        .enumerate()
        .filter(|(_, s)| !s.environment.is_protected() && !s.replica)
        .min_by_key(|(other, _)| at.abs_diff(*other))?;
    Some(Ground {
        name: nearest.environment.name.to_string().into(),
        saved: Some(Box::new(nearest.clone())),
        here: false,
    })
}

/// A connection there, with the secrets its window already holds, if one
/// is open.
pub(super) fn connect(
    ground: &Ground,
    place: &Place,
    cx: &App,
) -> impl Future<Output = Result<Connection, SharedString>> + use<> {
    let (target, credentials) = match ground.saved.as_deref().filter(|_| !ground.here) {
        // Where the window is, which its saved connection may not say.
        None => place.connection.another(),
        Some(saved) => {
            let held = windows::connection_of(saved.id, cx);
            let credentials = held.map_or_else(
                || Credentials::of(saved),
                |connection| Credentials::like(&connection.spare()),
            );
            (windows::target_of(saved), credentials)
        }
    };
    let target = windows::prepared(target, cx);
    let cx = cx.to_async();
    async move {
        let target = target.await;
        cx.update(|cx| Connection::open(cx.global::<Io>(), target, credentials))
            .await
            .map_err(|error| error.to_string().into())
    }
}
