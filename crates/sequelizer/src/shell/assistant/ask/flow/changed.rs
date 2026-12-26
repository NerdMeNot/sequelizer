//! "Why did flights fall in September?": the answer is the figure over
//! time, and under it the change told apart (`shell/why.rs`), read through
//! the AI's session and audited, so the few words on the rows can say
//! which parts made it.

use gpui::{AppContext as _, AsyncApp, WeakEntity};
use sequelizer_engine::why::Why;
use sequelizer_sql::why::MOST;

use super::read_for;
use crate::shell::assistant::Assistant;
use crate::shell::assistant::ask::{Ran, Session};
use crate::shell::why::{WhyAsked, WhyView};

/// The change the person asks about in `ran`, told apart.
pub(super) async fn why(
    this: &WeakEntity<Assistant>,
    session: &Session,
    ran: &Ran,
    cx: &mut AsyncApp,
) -> Option<(WhyAsked, Why)> {
    let asked = this
        .read_with(cx, |assistant, _| assistant.why_of_newest(ran))
        .ok()
        .flatten()?;
    let sql = &asked.others.first()?.sql;
    let read = read_for(this, session, (sql, MOST, "to say why it changed"), cx).await;
    let why = asked.of_rows(&read.ok()?.rows)?;
    Some((asked, why))
}

/// Shows it under the newest answer.
pub(super) fn show(this: &WeakEntity<Assistant>, asked: WhyAsked, why: Why, cx: &mut AsyncApp) {
    this.update(cx, |assistant, cx| {
        let Some((reader, index)) = assistant
            .own
            .clone()
            .zip(assistant.turns.len().checked_sub(1))
        else {
            return; // a handle; none until there is a connection
        };
        let view = cx.new(|_| WhyView::with(reader, asked, Some(why)));
        assistant.show_why_changed(index, view, cx);
    })
    // The window closed meanwhile.
    .ok();
}
