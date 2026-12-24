//! An assistant out of sight, that only writes a question's query: for
//! "Your questions, asked again". It reads the same facts and asks the
//! same model as the window's, but nothing is run, kept or said: whatever
//! the connection allows, the AI goes no further than suggesting.

use gpui::{App, AppContext as _, AsyncApp, Context, Entity, SharedString, WeakEntity};
use sequelizer_engine::AiAccess;
use tokio::sync::oneshot;

use super::ask::Phase;
use super::{Assistant, Rules, State};

/// What makes it quiet, and who waits for its answer.
#[derive(Default)]
pub(super) struct Quiet {
    waiting: Option<oneshot::Sender<()>>,
}

impl Quiet {
    /// The answer has ended.
    pub(super) fn ended(&mut self) {
        if let Some(waiting) = self.waiting.take() {
            // Whoever asked may have looked away.
            waiting.send(()).ok();
        }
    }
}

impl Rules {
    /// The same, with nothing the AI may run.
    pub(super) fn only_suggest(self) -> Self {
        Self {
            access: AiAccess::SuggestOnly,
            unasked: false,
            ..self
        }
    }
}

impl Assistant {
    /// A quiet one on the same connection as `like`, its tables read.
    pub fn quiet(like: &Entity<Self>, cx: &mut App) -> Option<Entity<Self>> {
        let (place, catalog) = {
            let like = like.read(cx);
            // Its own place, and another handle on the catalog.
            (like.place.clone()?, std::sync::Arc::clone(&like.whole))
        };
        let quiet = cx.new(Self::new);
        quiet.update(cx, |quiet, cx| {
            quiet.quiet = Some(Quiet::default());
            quiet.set_place(place, cx);
            quiet.set_catalog(catalog, cx);
        });
        Some(quiet)
    }

    /// The query it writes for `question`, or why there is none.
    pub async fn write_for(
        this: &WeakEntity<Self>,
        question: &str,
        cx: &mut AsyncApp,
    ) -> Result<Box<str>, SharedString> {
        let closed = || SharedString::from("Closed");
        let (send, ended) = oneshot::channel();
        this.update(cx, |assistant, cx: &mut Context<Self>| {
            // Each is a question of its own, never a follow-up.
            assistant.forget(cx);
            if let Some(quiet) = &mut assistant.quiet {
                quiet.waiting = Some(send);
            }
            assistant.ask(question, cx);
        })
        .map_err(|_| closed())?;
        ended.await.map_err(|_| closed())?;
        this.read_with(cx, |assistant, _| assistant.wrote())
            .map_err(|_| closed())?
    }

    fn wrote(&self) -> Result<Box<str>, SharedString> {
        let turn = self.turns.last().ok_or("Closed")?;
        match &turn.state {
            State::Failed { trouble, .. } => return Err(trouble.said.to_string().into()),
            State::Stopped(why) => return Err(why.to_string().into()),
            State::Working(_) | State::Done => {}
        }
        let Some(asking) = &turn.ask else {
            return Err("Not read as a question for figures".into());
        };
        match (&asking.sql, asking.phase) {
            // The caller's own copy: this one is asked the next question.
            (Some(sql), Phase::Ready) => Ok(sql.clone()),
            (_, Phase::Choosing | Phase::Missing) => Err("It would ask what you mean".into()),
            _ => Err(asking.why.as_ref().map_or_else(
                || "Couldn\u{2019}t say".into(),
                |why| why.to_string().into(),
            )),
        }
    }
}
