//! A conversation with tools: the model asks for a tool, the caller runs it
//! and answers, and the model goes on until it answers in words.
//!
//! The gateway knows nothing of databases: a [`Tool`] is a name, what it
//! does, and its arguments, all text. The caller decides what each tool
//! does and whether to run it; [`Gateway::step`] only carries the turns.

use std::pin::Pin;
use std::sync::Arc;

use futures_core::Stream;
use rig_core::completion::{
    CachePoint, CacheRetention, CompletionRequest, CompletionResponse, FinishReason, OnUnsupported,
    ToolDefinition,
};
use rig_core::message::{
    Message, ToolCall, ToolChoice, ToolName, ToolResult, ToolResultContent, UserContent,
};
use rig_core::serde_json::{Map, Value, json};
use rig_core::streaming::{Item, StreamEvent};

use crate::thinking::{Effort, Thinking};
use crate::written::{Sieve, without_calls};
use crate::{Error, Gateway, Spend};

/// What arrives while a reply streams.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heard<'a> {
    /// The model's thinking, as its provider tells it: often a summary.
    Thought(&'a str),
    /// The reply's own words.
    Said(&'a str),
}

/// A tool the model may call. Every argument is text and required: the
/// tools Sequelizer offers take a table's name or a query, nothing more.
#[derive(Debug, Clone)]
pub struct Tool {
    pub(crate) definition: Arc<ToolDefinition>,
}

impl Tool {
    /// `arguments` are each argument's name and what it is for.
    pub fn new(name: &str, description: &str, arguments: &[(&str, &str)]) -> Result<Self, Error> {
        let name = ToolName::new(name).map_err(|_| Error::Turn("a tool needs a name".into()))?;
        let properties: Map<String, Value> = arguments
            .iter()
            .map(|(argument, about)| {
                (
                    (*argument).to_owned(),
                    json!({ "type": "string", "description": about }),
                )
            })
            .collect();
        let required: Vec<&str> = arguments.iter().map(|(argument, _)| *argument).collect();
        let parameters = json!({
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        });
        Ok(Self {
            definition: Arc::new(ToolDefinition::new(name, description, parameters)),
        })
    }

    #[must_use]
    pub fn name(&self) -> &str {
        self.definition.name.as_str()
    }
}

/// One call the model asked for.
#[derive(Debug, Clone)]
pub struct Call {
    call: ToolCall,
}

impl Call {
    /// The tool's name, as the model sent it: it may name no tool offered.
    #[must_use]
    pub fn name(&self) -> &str {
        self.call.function.name.as_str()
    }

    /// The tool and what it is given, as text: `run_query {"sql":"…"}`.
    #[must_use]
    pub fn written(&self) -> String {
        let given = rig_core::serde_json::to_string(&self.call.function.arguments);
        format!("{} {}", self.name(), given.unwrap_or_default())
    }

    /// Whether it asks for just what `other` did.
    #[must_use]
    pub fn repeats(&self, other: &Self) -> bool {
        self.name() == other.name() && self.call.function.arguments == other.call.function.arguments
    }

    /// One text argument. `None` if it is missing or not text.
    #[must_use]
    pub fn text(&self, argument: &str) -> Option<&str> {
        self.call
            .function
            .arguments
            .get(argument)
            .and_then(Value::as_str)
    }
}

/// What one step brought back.
#[derive(Debug)]
pub struct Stepped {
    /// What the model said in words this step; may be empty when it only
    /// asked for tools.
    pub text: String,
    /// The tools it asked for, in order. Empty: the answer is complete.
    pub calls: Vec<Call>,
    /// It ran into the reply's limit: what it said stops short.
    pub cut: bool,
    pub spend: Spend,
}

/// What the model is yet to answer: what was said to it since its last
/// reply, and what the tools it called came back with, or why one failed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Unanswered {
    pub words: String,
    pub found: Vec<Result<String, String>>,
}

/// How a step is sent: the system preamble, the tools offered, the
/// longest reply, and how hard to think over it.
#[derive(Debug, Clone, Copy)]
pub struct Turn<'a> {
    pub preamble: &'a str,
    pub tools: &'a [Tool],
    pub max_tokens: u64,
    pub effort: Effort,
}

/// The turns so far. Each message is shared with the requests that carried
/// it, so sending the conversation again copies pointers, not text.
#[derive(Debug, Clone, Default)]
pub struct Conversation {
    history: Vec<Arc<Message>>,
    /// Where each question starts in `history`.
    questions: Vec<usize>,
    /// The next reply is to be words: no tool may be called.
    in_words: bool,
}

impl Conversation {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The person's question.
    pub fn ask(&mut self, question: &str) {
        self.in_words = false;
        self.questions.push(self.history.len());
        self.history.push(Arc::new(Message::user(question)));
    }

    /// Keeps only the last `questions` questions, with their steps and
    /// answers: a long conversation sends its recent part, not all of it.
    pub fn keep_last(&mut self, questions: usize) {
        let Some(from) = self.questions.len().checked_sub(questions).map(|at| {
            self.questions
                .get(at)
                .copied()
                .unwrap_or(self.history.len())
        }) else {
            return;
        };
        self.history.drain(..from);
        self.questions = self
            .questions
            .iter()
            .filter_map(|at| at.checked_sub(from))
            .collect();
    }

    /// Forgets the last question with its steps and answer: the person
    /// asks it again, or asks it another way. Whether there was one.
    pub fn forget_last(&mut self) -> bool {
        let Some(from) = self.questions.pop() else {
            return false;
        };
        self.history.truncate(from);
        true
    }

    /// Puts `answer` in place of whatever followed the last question: the
    /// answer it was given grew (a query, then what its rows say). Whether
    /// there was a question.
    pub fn revise_last(&mut self, answer: &str) -> bool {
        let Some(&from) = self.questions.last() else {
            return false;
        };
        self.history.truncate(from + 1);
        self.history.push(Arc::new(Message::assistant(answer)));
        true
    }

    /// A question asked and answered before, as a thread kept on disk
    /// holds it: the person's words and the model's last answer. The
    /// steps in between are not sent again; the answer says what they
    /// found.
    pub fn answered(&mut self, question: &str, answer: &str) {
        self.questions.push(self.history.len());
        self.history.push(Arc::new(Message::user(question)));
        self.history.push(Arc::new(Message::assistant(answer)));
    }

    /// Answers every call of the last step, in order, as one message:
    /// providers expect each call answered before the model goes on. Each
    /// answer is the tool's output, or why it failed or was refused.
    pub fn answer(&mut self, answers: impl IntoIterator<Item = (Call, Result<String, String>)>) {
        let results: Vec<ToolResult> = answers
            .into_iter()
            .map(|(call, outcome)| {
                let (text, is_error) = match outcome {
                    Ok(text) => (text, false),
                    Err(why) => (why, true),
                };
                ToolResult {
                    is_error,
                    ..call.call.result(vec![ToolResultContent::text(text)])
                }
            })
            .collect();
        if !results.is_empty() {
            self.history.push(Arc::new(Message::tool_results(results)));
        }
    }

    /// As [`Self::answer`], for the last time: `now` is said after the
    /// answers, and the next reply can only be words.
    pub fn answer_last(
        &mut self,
        answers: impl IntoIterator<Item = (Call, Result<String, String>)>,
        now: &str,
    ) {
        let mut answers: Vec<_> = answers.into_iter().collect();
        if let Some((_, Ok(text) | Err(text))) = answers.last_mut() {
            text.push_str("\n\n");
            text.push_str(now);
        }
        self.answer(answers);
        self.in_words = true;
    }

    /// Says `words` to the model under the same question: its last reply
    /// was no answer.
    pub fn remind(&mut self, words: &str) {
        self.history.push(Arc::new(Message::user(words)));
    }

    /// What the next step says to the model that it hasn't answered yet,
    /// for the person to read: a copy, as the step takes its own along.
    #[must_use]
    pub fn unanswered(&self) -> Unanswered {
        let from = self
            .history
            .iter()
            .rposition(|message| matches!(&**message, Message::Assistant(_)))
            .map_or(0, |at| at + 1);
        let mut waiting = Unanswered::default();
        let said = self.history.iter().skip(from);
        for content in said.flat_map(|message| match &**message {
            Message::User { content } => content.as_slice(),
            _ => &[],
        }) {
            match content {
                UserContent::Text(text) => {
                    if !waiting.words.is_empty() {
                        waiting.words.push_str("\n\n");
                    }
                    waiting.words.push_str(&text.text);
                }
                UserContent::ToolResult(result) => {
                    let text: String = result
                        .content
                        .iter()
                        .filter_map(|part| match part {
                            ToolResultContent::Text(text) => Some(&*text.text),
                            _ => None,
                        })
                        .collect();
                    waiting
                        .found
                        .push(if result.is_error { Err(text) } else { Ok(text) });
                }
                _ => {}
            }
        }
        waiting
    }

    /// How many messages it holds: the person's, the model's and the tools'.
    #[must_use]
    pub fn len(&self) -> usize {
        self.history.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.history.is_empty()
    }

    fn request(&self, turn: Turn<'_>, thinking: Thinking) -> CompletionRequest {
        // Any message would do: the history replaces it. Cloning the
        // history copies pointers.
        let mut request = CompletionRequest::new(Message::user(""));
        request.chat_history.clone_from(&self.history);
        let request = request
            .preamble(turn.preamble)
            .tools(turn.tools.iter().map(|tool| Arc::clone(&tool.definition)))
            .max_tokens(Some(thinking.room_for(turn.max_tokens)));
        let request = match thinking.at(turn.effort) {
            // One that takes no effort thinks as it does.
            Some(reasoning) => request
                .reasoning(reasoning)
                .on_unsupported(OnUnsupported::Ignore),
            None => request,
        };
        if turn.tools.is_empty() {
            return request;
        }
        // The tools are still named: providers want those of the calls so far.
        let request = if self.in_words {
            request.tool_choice(ToolChoice::None)
        } else {
            request
        };
        // Each step sends what the one before did and a little more: kept
        // by the provider, it costs a fraction. So do the tools and the
        // rules on their own, which the next question sends again whatever
        // it asks. A provider that can't isn't asked.
        let mut request = request
            .cache(CacheRetention::Short)
            .on_unsupported(OnUnsupported::Ignore);
        request.cache_points.push(CachePoint::System);
        request
    }
}

impl Gateway {
    /// Sends the conversation once. The model's reply joins it; if the
    /// reply asks for tools, answer them with [`Conversation::answer`]
    /// and step again.
    pub async fn step(
        &self,
        conversation: &mut Conversation,
        turn: Turn<'_>,
    ) -> Result<Stepped, Error> {
        if conversation.is_empty() {
            return Err(Error::Turn("nothing has been asked".into()));
        }
        let response = self
            .model
            .call(self.fitted(conversation.request(turn, self.thinking)))
            .await?;
        self.stepped(conversation, response)
    }

    /// As [`Self::step`], with the model's thinking and the reply's words
    /// handed to `heard` as they arrive, fragment by fragment, for the
    /// person to read while the rest comes. What it returns is what `step`
    /// would: the whole reply.
    pub async fn step_streaming(
        &self,
        conversation: &mut Conversation,
        turn: Turn<'_>,
        mut heard: impl FnMut(Heard<'_>),
    ) -> Result<Stepped, Error> {
        if conversation.is_empty() {
            return Err(Error::Turn("nothing has been asked".into()));
        }
        let request = || self.fitted(conversation.request(turn, self.thinking));
        let response = match self
            .streamed(self.thinking.shown(request()), &mut heard)
            .await
        {
            Err(error) if self.thinking.refused(&error) => {
                self.streamed(request(), &mut heard).await?
            }
            streamed => streamed?,
        };
        self.stepped(conversation, response)
    }

    async fn streamed(
        &self,
        request: CompletionRequest,
        heard: &mut impl FnMut(Heard<'_>),
    ) -> Result<CompletionResponse, Error> {
        let mut streamed = self.model.stream(request)?;
        let mut sieve = Sieve::default();
        // An error ends the stream; `finish` then returns it.
        while let Some(Ok(item)) =
            std::future::poll_fn(|cx| Pin::new(&mut streamed).poll_next(cx)).await
        {
            match item {
                Item::Event(StreamEvent::Text { text, .. }) => {
                    let said = sieve.pass(&text);
                    if !said.is_empty() {
                        heard(Heard::Said(said));
                    }
                }
                Item::Event(StreamEvent::Reasoning { text, .. }) => heard(Heard::Thought(&text)),
                _ => {}
            }
        }
        Ok(streamed.finish().await?)
    }

    /// What one reply brings: its words, its calls and its cost; the reply
    /// joins the conversation.
    fn stepped(
        &self,
        conversation: &mut Conversation,
        response: CompletionResponse,
    ) -> Result<Stepped, Error> {
        if let Some(error) = response.error {
            return Err(Error::Turn(error.into_boxed_str()));
        }
        let calls: Vec<Call> = response
            .tool_calls()
            .map(|call| Call { call: call.clone() })
            .collect();
        if let Some(message) = response.message() {
            conversation.history.push(Arc::new(message));
        }
        Ok(Stepped {
            text: without_calls(response.text()),
            calls,
            cut: response.finish_reason() == Some(FinishReason::Length),
            spend: self.priced(Spend::from(&response.usage)),
        })
    }
}

impl Spend {
    /// Two steps' spend together. A cost either side lacks stays unknown
    /// only if both lack it.
    #[must_use]
    pub fn plus(self, other: Self) -> Self {
        let add_u = |a: Option<u64>, b: Option<u64>| match (a, b) {
            (Some(a), Some(b)) => Some(a.saturating_add(b)),
            (a, b) => a.or(b),
        };
        let add_f = |a: Option<f64>, b: Option<f64>| match (a, b) {
            (Some(a), Some(b)) => Some(a + b),
            (a, b) => a.or(b),
        };
        Self {
            input_tokens: add_u(self.input_tokens, other.input_tokens),
            cached_tokens: add_u(self.cached_tokens, other.cached_tokens),
            output_tokens: add_u(self.output_tokens, other.output_tokens),
            cost_usd: add_f(self.cost_usd, other.cost_usd),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_long_conversation_keeps_its_last_questions() {
        let mut conversation = Conversation::new();
        conversation.answered("one?", "1");
        conversation.answered("two?", "2");
        conversation.ask("three?");
        assert_eq!(conversation.len(), 5);
        conversation.keep_last(5);
        assert_eq!(conversation.len(), 5, "fewer than the limit: all kept");
        conversation.keep_last(2);
        assert_eq!(conversation.len(), 3, "two? and its answer, then three?");
        conversation.ask("four?");
        conversation.keep_last(1);
        assert_eq!(conversation.len(), 1);
        conversation.keep_last(0);
        assert!(conversation.is_empty());
    }

    #[test]
    fn what_the_model_is_yet_to_answer_is_told_apart() {
        let mut conversation = Conversation::new();
        assert_eq!(conversation.unanswered(), Unanswered::default());
        conversation.answered("one?", "1");
        conversation.ask("two?");
        conversation.remind("In words.");
        assert_eq!(conversation.unanswered().words, "two?\n\nIn words.");
        conversation.revise_last("2");
        assert_eq!(conversation.unanswered(), Unanswered::default());
        conversation.answer([
            (call("run_query", json!({})), Ok("a | b".into())),
            (call("run_query", json!({})), Err("refused".into())),
        ]);
        let found = conversation.unanswered().found;
        assert_eq!(found, [Ok("a | b".into()), Err("refused".into())]);
        let call = call("run_query", json!({ "sql": "select 1" }));
        assert_eq!(call.written(), r#"run_query {"sql":"select 1"}"#);
    }

    #[test]
    fn the_last_answer_is_revised_in_place() {
        let mut conversation = Conversation::new();
        assert!(!conversation.revise_last("nothing asked"));
        conversation.answered("one?", "1");
        conversation.answered("sales?", "```sql\nSELECT 1\n```");
        assert!(conversation.revise_last("```sql\nSELECT 1\n```\n\nSales were 1."));
        assert_eq!(conversation.len(), 4, "one question, one answer each");
        conversation.ask("and by day?");
        assert!(conversation.revise_last("by day"));
        assert_eq!(conversation.len(), 6);
    }

    #[test]
    fn the_last_question_is_forgotten_with_its_answer() {
        let mut conversation = Conversation::new();
        conversation.answered("one?", "1");
        conversation.answered("two?", "2");
        assert!(conversation.forget_last());
        assert_eq!(conversation.len(), 2, "one? and its answer stay");
        conversation.ask("two, put another way?");
        assert_eq!(conversation.len(), 3);
        assert!(conversation.forget_last());
        assert!(conversation.forget_last());
        assert!(conversation.is_empty());
        assert!(!conversation.forget_last());
    }

    use rig_core::message::{CallId, ToolFunction};

    use super::*;

    fn call(name: &str, arguments: Value) -> Call {
        Call {
            call: ToolCall::new(
                CallId::from_wire("call-1"),
                ToolFunction::new(ToolName::new(name).unwrap(), arguments),
            ),
        }
    }

    #[test]
    fn a_tool_takes_required_text_arguments() {
        let tool = Tool::new("run_query", "Runs a query", &[("sql", "One SELECT")]).unwrap();
        assert_eq!(tool.name(), "run_query");
        let parameters = &tool.definition.parameters;
        assert_eq!(parameters["required"], json!(["sql"]));
        assert_eq!(parameters["properties"]["sql"]["type"], "string");
        assert!(Tool::new("", "nothing", &[]).is_err());
    }

    #[test]
    fn a_call_reads_its_text_arguments_only() {
        let call = call("run_query", json!({ "sql": "select 1", "rows": 5 }));
        assert_eq!(call.name(), "run_query");
        assert_eq!(call.text("sql"), Some("select 1"));
        assert_eq!(call.text("rows"), None);
        assert_eq!(call.text("missing"), None);
    }

    #[test]
    fn a_kept_thread_comes_back_as_questions_and_answers() {
        let mut conversation = Conversation::new();
        conversation.answered("How many orders?", "12.");
        conversation.ask("And yesterday?");
        assert_eq!(conversation.len(), 3);
        assert_eq!(
            conversation.history[1].final_answer().as_deref(),
            Some("12.")
        );
    }

    #[test]
    fn answers_go_back_as_one_message_with_errors_marked() {
        let mut conversation = Conversation::new();
        conversation.ask("How many orders?");
        conversation.answer([
            (call("a", json!({})), Ok("12".to_owned())),
            (call("b", json!({})), Err("refused".to_owned())),
        ]);
        assert_eq!(conversation.len(), 2);
        let results: Vec<&ToolResult> = conversation.history[1].results().collect();
        assert_eq!(results.len(), 2);
        assert!(!results[0].is_error);
        assert!(results[1].is_error);
        conversation.answer([]);
        assert_eq!(conversation.len(), 2);
    }

    #[test]
    fn the_request_carries_the_preamble_first_and_the_tools() {
        let mut conversation = Conversation::new();
        conversation.ask("hi");
        let tools = [Tool::new("describe_table", "Columns", &[("table", "name")]).unwrap()];
        let turn = Turn {
            preamble: "be brief",
            tools: &tools,
            max_tokens: 100,
            effort: Effort::Usual,
        };
        let request = conversation.request(turn, Thinking::None);
        assert_eq!(request.chat_history.len(), 2);
        assert!(
            matches!(&*request.chat_history[0], Message::System { content } if content == "be brief")
        );
        assert_eq!(request.tools.len(), 1);
        assert_eq!(request.max_tokens, Some(100));
    }

    #[test]
    fn after_the_last_look_only_words_are_asked_for() {
        let mut conversation = Conversation::new();
        conversation.ask("How many VIPs?");
        let tools = [Tool::new("find_tables", "Tables", &[("words", "any")]).unwrap()];
        let turn = Turn {
            preamble: "",
            tools: &tools,
            max_tokens: 100,
            effort: Effort::Usual,
        };
        let choice = |conversation: &Conversation| {
            let request = conversation.request(turn, Thinking::None);
            assert_eq!(request.tools.len(), 1, "providers want the tools named");
            request.tool_choice
        };
        conversation.answer([(call("a", json!({})), Ok("none".to_owned()))]);
        assert_eq!(choice(&conversation), None);
        conversation.answer_last(
            [(call("b", json!({})), Err("none".to_owned()))],
            "Answer now.",
        );
        assert_eq!(choice(&conversation), Some(ToolChoice::None));
        let last = conversation.history.last().unwrap();
        assert!(format!("{last:?}").contains("Answer now."));
        // The next question looks again.
        conversation.ask("And orders?");
        assert_eq!(choice(&conversation), None);
    }

    #[test]
    fn a_call_repeats_one_with_the_same_words_only() {
        let looked = call("find_tables", json!({ "words": "vip" }));
        assert!(looked.repeats(&call("find_tables", json!({ "words": "vip" }))));
        assert!(!looked.repeats(&call("find_tables", json!({ "words": "tier" }))));
        assert!(!looked.repeats(&call("facts", json!({ "words": "vip" }))));
    }

    #[test]
    fn spend_adds_up_and_keeps_what_is_known() {
        let a = Spend {
            input_tokens: Some(10),
            cached_tokens: Some(4),
            output_tokens: None,
            cost_usd: Some(0.5),
        };
        let b = Spend {
            input_tokens: Some(5),
            cached_tokens: None,
            output_tokens: Some(3),
            cost_usd: None,
        };
        let sum = a.plus(b);
        assert_eq!(sum.input_tokens, Some(15));
        assert_eq!(sum.cached_tokens, Some(4));
        assert_eq!(sum.output_tokens, Some(3));
        assert_eq!(sum.cost_usd, Some(0.5));
    }
}
