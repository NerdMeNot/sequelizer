//! What only a server is asked, answered by `MySQL` or `MariaDB`.

use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

use sequelizer_engine::optimise::{Trial, TrialStep, Tried};
use sequelizer_mysql::MySql;
use tokio::sync::{mpsc, oneshot};

use super::{Error, Owner, Request, tell};

/// How often a trial that was given up on is told to stop: between two of
/// its statements there is nothing to stop.
const AGAIN: Duration = Duration::from_millis(50);

/// Answers one request. A reply nobody waits for any more is fine to drop.
pub(super) fn answer(held: &MySql, request: Request) {
    match request {
        Request::Databases { reply } => tell(reply, held.databases()),
        Request::Now { reply } => tell(reply, held.now()),
        Request::Health { reply } => tell(reply, held.health()),
        // No table has an owner here: who may do what is granted.
        Request::OwnerOf { reply, .. } => {
            let acting = held.acting();
            tell(
                reply,
                acting.map(|acting| Owner {
                    acting,
                    owner: None,
                }),
            );
        }
        Request::Held {
            tables,
            longer,
            reply,
        } => {
            let tables: Vec<(&str, &str)> =
                tables.iter().map(|t| (&*t.schema, &*t.table)).collect();
            tell(reply, held.held(&tables, longer));
        }
        Request::Optimise {
            statements,
            span,
            busy_ms,
            reply,
        } => tell(reply, held.optimise(&statements, span, busy_ms)),
        Request::CompareRewrite {
            query,
            rewritten,
            reply,
        } => tell(reply, held.compare_rewrite(&query, &rewritten)),
        Request::TryIndex {
            trial,
            steps,
            reply,
        } => {
            let tried = try_index(held, &trial, &steps, &reply);
            tell(reply, tried);
        }
        // `inside` sends no other here.
        _ => {}
    }
}

/// Tries an index for as long as somebody waits for `reply`.
fn try_index(
    held: &MySql,
    trial: &Trial,
    steps: &mpsc::UnboundedSender<TrialStep>,
    reply: &oneshot::Sender<Result<Tried, Error>>,
) -> Result<Tried, Error> {
    let canceller = held.canceller();
    let (trying, over) = std::sync::mpsc::channel::<()>();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            while over.recv_timeout(AGAIN) == Err(RecvTimeoutError::Timeout) {
                if reply.is_closed() {
                    canceller.cancel();
                }
            }
        });
        let mut say = |step| {
            // Nobody watches the steps any more.
            steps.send(step).ok();
        };
        let tried = held.try_index(trial, &mut say, &|| reply.is_closed());
        drop(trying);
        Ok(tried?)
    })
}
