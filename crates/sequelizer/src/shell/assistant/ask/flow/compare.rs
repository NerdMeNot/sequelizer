//! A one-figure answer over a period, set against the period before: the
//! same query with its dates moved by code (`Period::moved_to`), read once
//! more through the AI's read-only session and audited.

use gpui::{AsyncApp, WeakEntity};
use sequelizer_context::ask::Source;
use sequelizer_context::ask::shape::Shape;

use super::read_for;
use crate::shell::assistant::Assistant;
use crate::shell::assistant::ask::{Before, Ran, Session, today};

/// The period before's figures, when the answer is figures over a period
/// whose dates the query says plainly.
pub(super) async fn before(
    this: &WeakEntity<Assistant>,
    session: &Session,
    ran: &Ran,
    cx: &mut AsyncApp,
) -> Option<Before> {
    if !matches!(ran.shape, Shape::Figures(_)) {
        return None;
    }
    let (period, sql) = this
        .read_with(cx, |assistant, _| {
            let asking = assistant.turns.last()?.ask.as_ref()?;
            let period =
                asking
                    .reading
                    .parts
                    .iter()
                    .find_map(|part| match &part.meaning()?.source {
                        Source::Period(period) => Some(*period),
                        _ => None,
                    })?;
            Some((period, asking.sql.clone()?))
        })
        .ok()
        .flatten()?;
    let earlier = period.before();
    let moved = period.moved_to(&earlier, &sql)?;
    let rows = read_for(
        this,
        session,
        (&moved, 1, "to compare with the period before"),
        cx,
    )
    .await
    .ok()?;
    let row = rows.rows.first()?;
    let values = row
        .iter()
        .map(|cell| cell.as_deref().and_then(|v| v.trim().parse::<f64>().ok()))
        .collect();
    Some(Before {
        said: earlier.said(today()).into(),
        values,
        sql: moved.into(),
        now: period.said(today()).into(),
        days: (
            period.until.days_since(period.from),
            earlier.until.days_since(earlier.from),
        ),
    })
}
