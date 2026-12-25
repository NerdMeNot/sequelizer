//! What the model does while the person waits, shown as it happens: its
//! thinking as it arrives, then a step that keeps it, with how long it
//! took and what it cost. Thinking stays in the window: it may repeat what
//! rows said, so it is never kept with a conversation.

use std::time::Duration;

use gpui::{AsyncApp, Div, ParentElement as _, Styled as _, Task, WeakEntity, div, px, rgb};
use sequelizer_ai::Spend;
use tokio::sync::mpsc::UnboundedReceiver;

use super::{Assistant, State, Turn};
use crate::ai::Heard;
use crate::markdown;
use crate::theme::Palette;
use crate::theme::size::{S3, S4};
use crate::theme::ty::Type as _;
use crate::units;

/// How much of the thinking is shown while it goes on: the newest of it.
const TAIL: usize = 420;
/// The most room it takes meanwhile.
const TALL: f32 = 112.;
/// How often what arrived is drawn.
const FRAME: Duration = Duration::from_millis(50);

/// Where a step's words go as they arrive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Words {
    /// Into the answer.
    Answer,
    /// Into the sentences over an answer's rows.
    Summary,
    /// Nowhere: they are for the app to read, not the person.
    Unsaid,
}

impl Turn {
    /// Takes in what arrived since the last frame.
    fn hear(&mut self, thought: &str, said: &str, words: Words) {
        self.thinking.push_str(thought);
        match words {
            Words::Answer if !said.is_empty() => {
                self.streaming.push_str(said);
                self.state = State::Working("Writing…");
            }
            Words::Answer if !thought.is_empty() => self.state = State::Working("Thinking…"),
            Words::Summary => {
                if let Some(asking) = &mut self.ask {
                    asking.summary.push_str(said);
                }
            }
            Words::Answer | Words::Unsaid => {}
        }
    }
}

/// Draws a step's thinking and words as they arrive on `hearing`, at most
/// twenty times a second. Ends when the step's sender is dropped.
pub(super) fn listen(
    this: &WeakEntity<Assistant>,
    mut hearing: UnboundedReceiver<Heard>,
    words: Words,
    cx: &AsyncApp,
) -> Task<()> {
    let this = WeakEntity::clone(this);
    cx.spawn(async move |cx| {
        while let Some(first) = hearing.recv().await {
            let (mut thought, mut said) = (String::new(), String::new());
            let mut next = Some(first);
            while let Some(heard) = next {
                match heard {
                    Heard::Thought(more) => thought.push_str(&more),
                    Heard::Said(more) => said.push_str(&more),
                }
                next = hearing.try_recv().ok();
            }
            let drawn = this.update(cx, |assistant, cx| {
                assistant.update_turn(cx, |turn| turn.hear(&thought, &said, words));
            });
            if drawn.is_err() {
                return;
            }
            cx.background_executor().timer(FRAME).await;
        }
    })
}

/// The newest of what is being thought, from the start of a word.
fn tail(thinking: &str) -> &str {
    let thinking = thinking.trim();
    let from = thinking
        .char_indices()
        .rev()
        .nth(TAIL)
        .map_or(0, |(at, _)| at);
    let rest = thinking.get(from..).unwrap_or(thinking);
    if from == 0 {
        return rest;
    }
    rest.split_once(char::is_whitespace)
        .map_or(rest, |(_, whole)| whole)
}

/// The thinking under the step it belongs to, while it goes on: its last
/// lines, the newest at the foot.
pub(super) fn now(thinking: &str, palette: &Palette) -> Option<Div> {
    let shown = tail(thinking);
    (!shown.is_empty()).then(|| {
        beside(palette)
            .max_h(px(TALL))
            .overflow_hidden()
            .flex()
            .flex_col()
            .justify_end()
            .child(markdown::view(shown, 0, palette))
    })
}

/// The whole of what was thought, once its step is opened.
pub(super) fn whole(thought: &str, palette: &Palette) -> Option<Div> {
    (!thought.is_empty()).then(|| beside(palette).child(markdown::view(thought, 0, palette)))
}

fn beside(palette: &Palette) -> Div {
    div()
        .ml(px(S4))
        .pl(px(S3))
        .border_l_1()
        .border_color(rgb(palette.border))
        .small()
        .text_color(rgb(palette.muted))
}

/// An answer's price: cents, or its first two figures under one, so a
/// cheap answer still says what it cost.
pub(super) fn usd(cost: f64) -> String {
    if cost <= 0. {
        "$0".to_owned()
    } else if cost >= 0.01 {
        format!("${cost:.2}")
    } else if cost >= 0.0001 {
        format!("${cost:.4}")
    } else {
        "under $0.0001".to_owned()
    }
}

/// What a step took: "1.2 s · $0.0017", tokens where there is no price.
pub(super) fn took(ms: u64, spend: Spend) -> String {
    let time = match ms {
        0 => None,
        1..1_000 => Some(format!("{ms} ms")),
        _ => Some(format!("{}.{} s", ms / 1_000, ms % 1_000 / 100)),
    };
    let cost = spend.cost_usd.map(usd).or_else(|| {
        let tokens = tokens(spend);
        (tokens > 0).then(|| format!("{} tokens", units::compact(tokens)))
    });
    joined([time, cost])
}

/// What an answer cost, whole: "$0.0041 · 9 k tokens in (40% kept), 323 out".
pub(super) fn receipt(spend: Spend) -> String {
    let counted = spend.input_tokens.map(|input| {
        let kept = spend
            .cached_tokens
            .filter(|kept| *kept > 0 && input > 0)
            .map_or_else(String::new, |kept| {
                format!(" ({}% cached)", kept.min(input) * 100 / input)
            });
        let out = spend
            .output_tokens
            .map_or_else(String::new, |out| format!(", {} out", units::compact(out)));
        format!("{} tokens in{kept}{out}", units::compact(input))
    });
    joined([spend.cost_usd.map(usd), counted])
}

/// Every token of `spend`, in and out.
pub(super) fn tokens(spend: Spend) -> u64 {
    spend
        .input_tokens
        .unwrap_or(0)
        .saturating_add(spend.output_tokens.unwrap_or(0))
}

fn joined(said: [Option<String>; 2]) -> String {
    said.into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEND: Spend = Spend {
        input_tokens: Some(9_000),
        cached_tokens: Some(3_600),
        output_tokens: Some(323),
        cost_usd: Some(0.0041),
    };

    #[test]
    fn a_cheap_answer_still_says_what_it_cost() {
        assert_eq!(usd(0.0041), "$0.0041");
        assert_eq!(usd(0.024), "$0.02");
        assert_eq!(usd(0.), "$0");
        assert_eq!(usd(0.000_02), "under $0.0001");
    }

    #[test]
    fn a_receipt_says_money_first_then_tokens() {
        assert_eq!(
            receipt(SPEND),
            "$0.0041 · 9 k tokens in (40% cached), 323 out"
        );
        assert_eq!(receipt(Spend::default()), "", "nothing known, nothing said");
        let local = Spend {
            cost_usd: None,
            cached_tokens: None,
            ..SPEND
        };
        assert_eq!(receipt(local), "9 k tokens in, 323 out");
        assert_eq!(took(1_200, SPEND), "1.2 s · $0.0041");
        assert_eq!(took(0, local), "9 k tokens");
    }

    #[test]
    fn long_thinking_shows_its_newest_words_whole() {
        assert_eq!(tail("  Orders has a status. "), "Orders has a status.");
        let long = "één twee ".repeat(200);
        let shown = tail(&long);
        assert!(shown.chars().count() <= TAIL);
        assert!(
            shown.starts_with("één") || shown.starts_with("twee"),
            "{shown}"
        );
        assert!(shown.ends_with("twee"));
    }

    #[test]
    fn words_go_where_the_step_sends_them() {
        let mut turn = Turn::new(1, "How many orders?");
        turn.hear("Counting", "", Words::Answer);
        assert!(matches!(turn.state, State::Working("Thinking…")));
        turn.hear(" them.", "There are 12", Words::Answer);
        assert_eq!(turn.thinking, "Counting them.");
        assert_eq!(turn.streaming, "There are 12");
        turn.hear("", "SELECT 1", Words::Unsaid);
        assert_eq!(turn.streaming, "There are 12", "the app's to read");
    }
}
