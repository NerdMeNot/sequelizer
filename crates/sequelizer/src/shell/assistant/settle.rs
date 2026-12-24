//! A line that differs on this environment, settled where it came up: the
//! answer says why the line isn't used, the person says which it is in one
//! press, and the answer is made again with it. Kept for this environment
//! alone and never asked again; Undo asks again.

use std::sync::Arc;

use gpui::{
    Context, Div, InteractiveElement as _, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, WeakEntity,
};
use sequelizer_context::Name;
use sequelizer_context::fits;
use sequelizer_store::{Error, Scope, Store};

use super::steps::{strip, trouble_strip};
use super::{Assistant, AssistantEvent};
use crate::assets::Icon;
use crate::local::Local;
use crate::shell::meaning::Meaning;
use crate::shell::meaning::fit::{self, Unasked};
use crate::theme::Palette;
use crate::ui::{Button, Kind};

/// What the person said of a line, for this environment alone.
#[derive(Debug, Clone)]
pub(super) struct Settled {
    table: Name,
    line: Box<str>,
    /// "Kept for production: it's cents.", or why it wasn't kept.
    said: SharedString,
    kept: bool,
}

impl Assistant {
    /// Keeps answer `pick` to the line turn `turn` asks about, then makes
    /// the answer again with it.
    fn say_here(&mut self, turn: u64, pick: usize, cx: &Context<Self>) {
        let here = self.here().to_owned();
        let asking = self.turns.iter_mut().find(|one| one.id == turn);
        // Taken, so a second press finds nothing to keep.
        let Some(asked) = asking.and_then(|one| one.differs.take()) else {
            return;
        };
        let Unasked {
            table,
            difference,
            answers,
        } = *asked;
        let Some((label, choice)) = answers.into_iter().nth(pick) else {
            return;
        };
        let settled = Settled {
            table,
            line: difference.key,
            said: format!("Kept for {here}: {}.", small(&label)).into(),
            kept: true,
        };
        // The store's job owns its copies.
        let (table, line) = (settled.table.clone(), settled.line.clone());
        self.keep_said(
            move |store, at, catalog| fit::choose(store, at, catalog, (&table, &line), &choice),
            move |assistant, failed, cx| {
                let settled = failed.map_or_else(
                    || settled.clone(),
                    |why| Settled {
                        said: why,
                        kept: false,
                        ..settled.clone()
                    },
                );
                assistant.made_again(turn, Some(settled), cx);
            },
            cx,
        );
    }

    /// Lets go of what was said, and asks again.
    fn unsay_here(&mut self, turn: u64, cx: &Context<Self>) {
        let said = self.turns.iter_mut().find(|one| one.id == turn);
        let Some(settled) = said.and_then(|one| one.settled.take()) else {
            return;
        };
        let (table, line) = (settled.table.clone(), settled.line.clone());
        self.keep_said(
            move |store, at, catalog| fit::unchoose(store, at, catalog, (&table, &line)),
            move |assistant, failed, cx| {
                let still = failed.map(|why| Settled {
                    said: why,
                    kept: false,
                    ..settled.clone()
                });
                assistant.made_again(turn, still, cx);
            },
            cx,
        );
    }

    /// Runs `job` on the store's thread for this environment, then `then`
    /// with why it failed, if it did.
    fn keep_said(
        &self,
        job: impl FnOnce(&Store, (Scope<'_>, i64), &sequelizer_context::Catalog) -> Result<(), Error>
        + Send
        + 'static,
        then: impl FnOnce(&mut Self, Option<SharedString>, &mut Context<Self>) + 'static,
        cx: &Context<Self>,
    ) {
        let Some((place, here)) = self
            .place
            .as_ref()
            .and_then(|place| Some((place, place.environment.as_ref()?.id)))
        else {
            return;
        };
        // The job's own copy of where.
        let (label, database) = place.knowledge.clone();
        let catalog = Arc::clone(&self.whole);
        let keeping = cx.global::<Local>().ask(move |store| {
            let scope = Scope {
                connection: &label,
                database: &database,
            };
            job(store, (scope, here), &catalog)
        });
        cx.spawn(async move |this, cx| {
            let failed = match keeping.await {
                Some(Ok(())) => None,
                Some(Err(error)) => Some(format!("Not kept: {error}").into()),
                None => Some("Not kept: Sequelizer’s own file isn’t open.".into()),
            };
            this.update(cx, |assistant, cx| {
                then(assistant, failed, cx);
                // The table's Meaning tab says the same.
                if let Some((meaning, _)) = &assistant.known {
                    meaning.update(cx, Meaning::refresh).ok();
                }
            })
            // The window closed meanwhile; what was said is kept.
            .ok();
        })
        .detach();
    }

    /// The answer of `turn` made again, `settled` said over the new one;
    /// where it can't be (another was asked meanwhile, or nothing was
    /// kept), only said.
    fn made_again(&mut self, turn: u64, settled: Option<Settled>, cx: &mut Context<Self>) {
        let newest = self.turns.last().is_some_and(|last| last.id == turn);
        let kept = settled.as_ref().is_none_or(|settled| settled.kept);
        if kept && newest && self.may_retry() {
            self.retry(None, cx);
            self.update_turn(cx, |last| last.settled = settled);
            return;
        }
        if let Some(turn) = self.turns.iter_mut().find(|one| one.id == turn) {
            turn.settled = settled;
        }
        cx.notify();
    }

    /// This environment, as it is said in a sentence.
    fn here(&self) -> &str {
        let environment = self.place.as_ref().and_then(|p| p.environment.as_ref());
        environment.map_or("this connection", |environment| &*environment.name)
    }
}

/// `label` inside a sentence: "it's cents".
fn small(label: &str) -> String {
    let mut chars = label.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_lowercase().chain(chars).collect()
    })
}

/// What turn `index` says of a line that differs here: that it does, or
/// what the person said it is.
pub(super) fn lines(
    this: &WeakEntity<Assistant>,
    assistant: &Assistant,
    index: usize,
    palette: &Palette,
) -> Vec<Div> {
    let Some(turn) = assistant.turns.get(index) else {
        return Vec::new();
    };
    let asked = turn.differs.as_deref();
    let asked = asked.map(|asked| differs_row(this, assistant, (turn.id, asked), palette));
    let settled = turn.settled.as_ref();
    let settled = settled.map(|said| settled_row(this, assistant, (turn.id, said), palette));
    settled.into_iter().chain(asked).collect()
}

/// "Amounts look like cents on production, so the unit of amount isn't
/// used.", said once. On the newest answer it is settled here; on an
/// earlier one, on the table's Meaning tab, which Why opens too.
fn differs_row(
    this: &WeakEntity<Assistant>,
    assistant: &Assistant,
    (turn, asked): (u64, &Unasked),
    palette: &Palette,
) -> Div {
    let here = assistant.here();
    let what = fits::about(&asked.difference.key);
    let said = format!(
        "{} on {here}, so {what} isn’t used.",
        fits::sentence(&asked.difference.why)
    );
    let newest = assistant.turns.last().is_some_and(|last| last.id == turn);
    let may = newest && assistant.may_retry();
    let why = {
        let this = WeakEntity::clone(this);
        // The click's own copies.
        let (table, line) = (asked.table.clone(), asked.difference.key.clone());
        Button::new(
            ("turn-differs", turn),
            if may { "Why" } else { "Settle it" },
        )
        .kind(if may { Kind::Quiet } else { Kind::Secondary })
        .render(palette)
        .debug_selector(|| "turn-differs".to_owned())
        .on_click(move |_, _, cx| {
            this.update(cx, |_, cx| {
                cx.emit(AssistantEvent::Differs(table.clone(), line.clone()));
            })
            // The window closed meanwhile.
            .ok();
        })
    };
    // What the values here say is the one offered first, at the end of the
    // line, where the eye stops.
    let answers = asked.answers.iter().enumerate().rev().filter(|_| may);
    let answers = answers.map(|(pick, (label, _))| {
        let this = WeakEntity::clone(this);
        let button = Button::new(
            SharedString::from(format!("settle-{turn}-{pick}")),
            label.clone(), // the button owns its label
        );
        let button = if pick == 0 {
            button.kind(Kind::Primary).icon(Icon::Check)
        } else {
            button
        };
        button
            .render(palette)
            .debug_selector(move || format!("settle-{pick}"))
            .on_click(move |_, _, cx| {
                this.update(cx, |assistant, cx| assistant.say_here(turn, pick, cx))
                    // The window closed meanwhile.
                    .ok();
            })
    });
    strip(Icon::Scales, said.into(), palette)
        .child(why)
        .children(answers)
}

/// "Kept for production: it's cents.", with Undo on the newest answer.
fn settled_row(
    this: &WeakEntity<Assistant>,
    assistant: &Assistant,
    (turn, settled): (u64, &Settled),
    palette: &Palette,
) -> Div {
    let said = SharedString::clone(&settled.said);
    if !settled.kept {
        return trouble_strip(said, palette);
    }
    let newest = assistant.turns.last().is_some_and(|last| last.id == turn);
    let undo = (newest && assistant.may_retry()).then(|| {
        let this = WeakEntity::clone(this);
        Button::new(("settle-undo", turn), "Undo")
            .kind(Kind::Quiet)
            .render(palette)
            .debug_selector(|| "settle-undo".to_owned())
            .on_click(move |_, _, cx| {
                this.update(cx, |assistant, cx| assistant.unsay_here(turn, cx))
                    // The window closed meanwhile.
                    .ok();
            })
    });
    strip(Icon::Check, said, palette).children(undo)
}
