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
    let here = place.saved.as_ref().map(|saved| saved.id);
    let at = siblings.iter().position(|s| Some(s.id) == here)?;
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
    let held = if ground.here {
        Some(place.connection.spare())
    } else {
        let saved = ground.saved.as_ref();
        saved
            .and_then(|saved| windows::connection_of(saved.id, cx))
            .map(|connection| connection.spare())
    };
    let target = match &ground.saved {
        Some(saved) => Some((windows::target_of(saved), Credentials::of(saved))),
        None => crate::shell::dev_target()
            .map(|(target, password)| (target, Credentials::password(password))),
    };
    let opening = target.map(|(target, credentials)| {
        let credentials = held.map_or(credentials, |spare| Credentials::like(&spare));
        (windows::prepared(target, cx), credentials)
    });
    let cx = cx.to_async();
    async move {
        let (target, credentials) =
            opening.ok_or_else(|| SharedString::from("There is nowhere to connect to."))?;
        let target = target.await;
        cx.update(|cx| Connection::open(cx.global::<Io>(), target, credentials))
            .await
            .map_err(|error| error.to_string().into())
    }
}
