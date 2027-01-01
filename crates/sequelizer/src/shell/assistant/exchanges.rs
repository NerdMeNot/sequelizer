//! What the model was sent and what it said, step by step, as it was: for
//! the person to copy when an answer goes wrong (`report.rs`). Held in
//! memory for the newest steps alone, and gone with the conversation, as
//! it may repeat what rows said.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{AsyncApp, WeakEntity};
use sequelizer_ai::{Conversation, Spend, Stepped, Trouble, Unanswered};

use super::Assistant;

/// How many steps are held: about five questions' worth.
const MOST: usize = 24;
/// The most held of one text, in bytes: a request is longer only where the
/// whole catalog of a wide database goes with it.
const LONG: usize = 48 * 1024;

/// One step: what was sent and what came back.
#[derive(Debug)]
pub(super) struct Exchange {
    /// The turn it was for, by id.
    pub(super) turn: u64,
    /// The rules, with what is known of the database where it goes there;
    /// shared with the steps beside it that were told the same.
    pub(super) told: Arc<str>,
    /// They are the app's own words and nothing else.
    pub(super) fixed: bool,
    pub(super) sent: Unanswered,
    /// The reply, with the tools it called; or why none came.
    pub(super) said: Result<String, String>,
    pub(super) took: Duration,
    pub(super) spend: Spend,
}

/// The newest of them, the oldest first.
#[derive(Debug, Default)]
pub(super) struct Exchanges(VecDeque<Exchange>);

impl Exchanges {
    fn keep(&mut self, exchange: Exchange) {
        while self.0.len() >= MOST {
            self.0.pop_front();
        }
        self.0.push_back(exchange);
    }

    pub(super) fn of(&self, turn: u64) -> impl Iterator<Item = &Exchange> {
        self.0.iter().filter(move |exchange| exchange.turn == turn)
    }

    /// Takes in those of another try at the same turn.
    pub(super) fn join(&mut self, others: Self) {
        for exchange in others.0 {
            self.keep(exchange);
        }
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }
}

/// A step on its way: what it was sent, until its reply is in.
pub(super) struct Asked {
    told: Arc<str>,
    fixed: bool,
    sent: Unanswered,
    since: Instant,
}

impl Asked {
    pub(super) fn new((told, fixed): (&Arc<str>, bool), conversation: &Conversation) -> Self {
        let Unanswered { mut words, found } = conversation.unanswered();
        cut(&mut words);
        let cut_short = |mut text: String| {
            cut(&mut text);
            text
        };
        let found = found
            .into_iter()
            .map(|found| found.map(cut_short).map_err(cut_short))
            .collect();
        Self {
            told: Arc::clone(told),
            fixed,
            sent: Unanswered { words, found },
            since: Instant::now(),
        }
    }

    /// Keeps it with its reply, for the newest turn.
    pub(super) fn answered(
        self,
        this: &WeakEntity<Assistant>,
        stepped: &Result<Stepped, Trouble>,
        cx: &mut AsyncApp,
    ) {
        let (said, spend) = match stepped {
            Ok(stepped) => (Ok(reply(stepped)), stepped.spend),
            Err(trouble) => (
                Err(format!("{}\n{}", trouble.said, trouble.fix)),
                Spend::default(),
            ),
        };
        this.update(cx, |assistant, _| {
            let Some(turn) = assistant.turns.last().map(|turn| turn.id) else {
                return;
            };
            assistant.exchanges.keep(Exchange {
                turn,
                told: self.told,
                fixed: self.fixed,
                sent: self.sent,
                said,
                took: self.since.elapsed(),
                spend,
            });
        })
        // The window closed meanwhile.
        .ok();
    }
}

/// What came back, in words and calls.
fn reply(stepped: &Stepped) -> String {
    let mut said = String::from(stepped.text.trim());
    cut(&mut said);
    for call in &stepped.calls {
        said.push_str("\n\u{2192} ");
        said.push_str(&call.written());
    }
    if stepped.cut {
        said.push_str("\n(cut off: the longest a reply may be)");
    }
    said
}

/// Cuts `text` to the most that is held, and says so.
fn cut(text: &mut String) {
    if text.len() <= LONG {
        return;
    }
    text.truncate(text.floor_char_boundary(LONG));
    text.push_str("\n(cut: it was longer)");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_newest_steps_are_held_and_none_too_long() {
        let mut held = Exchanges::default();
        for turn in 0..40 {
            held.keep(Exchange {
                turn,
                told: Arc::from("rules"),
                fixed: true,
                sent: Unanswered::default(),
                said: Ok(String::new()),
                took: Duration::ZERO,
                spend: Spend::default(),
            });
        }
        assert_eq!(held.0.len(), MOST);
        assert_eq!(held.of(0).count(), 0);
        assert_eq!(held.of(39).count(), 1);
        held.clear();
        assert_eq!(held.of(39).count(), 0);

        let mut conversation = Conversation::new();
        conversation.ask(&"né ".repeat(LONG));
        let asked = Asked::new((&Arc::from("rules"), true), &conversation);
        assert!(asked.sent.words.len() < LONG + 40);
        assert!(asked.sent.words.ends_with("(cut: it was longer)"));
    }
}
