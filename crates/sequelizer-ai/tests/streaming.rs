//! A streamed step against a stand-in for a server on this machine (OpenAI's
//! `/v1/chat/completions`, as server-sent events; Ollama's own at the end): the
//! reply's words arrive fragment by fragment, and the step ends with the
//! whole reply, as an unstreamed one would.

use sequelizer_ai::{Conversation, Effort, Heard, Tool, Turn};

use server::{gateway, sent_to, serve_lines, serve_once};

#[cfg(test)]
mod server {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::thread;

    use sequelizer_ai::{Credential, Gateway, ModelRef, Route};

    /// Serves one chat request with `records`, each one event, and returns
    /// the request's body.
    pub fn serve_once(records: &'static [&'static str]) -> (String, thread::JoinHandle<String>) {
        serve("text/event-stream", "data: ", "\n\n", records)
    }

    /// As `serve_once`, each record a line, as Ollama's own API answers.
    pub fn serve_lines(records: &'static [&'static str]) -> (String, thread::JoinHandle<String>) {
        serve("application/x-ndjson", "", "\n", records)
    }

    fn serve(
        kind: &'static str,
        before: &'static str,
        after: &'static str,
        records: &'static [&'static str],
    ) -> (String, thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let serving = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                if line == "\r\n" {
                    break;
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let mut stream = reader.into_inner();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            for record in records {
                write!(stream, "{before}{record}{after}").unwrap();
                stream.flush().unwrap();
            }
            String::from_utf8(body).unwrap()
        });
        (address, serving)
    }

    /// The body `model` is sent, whatever comes of it.
    pub async fn sent_to(
        model: &str,
        tools: &[sequelizer_ai::Tool],
        effort: sequelizer_ai::Effort,
    ) -> String {
        let (address, serving) = serve_once(&["[DONE]"]);
        let route = Route::Catalog(ModelRef::parse(model).unwrap());
        let gateway = Gateway::connect_at(&route, Credential::key("k"), Some(&address)).unwrap();
        let mut conversation = sequelizer_ai::Conversation::new();
        conversation.ask("How are orders doing?");
        let turn = sequelizer_ai::Turn {
            preamble: "Answer briefly.",
            tools,
            max_tokens: 200,
            effort,
        };
        // Nothing answers it: only what was sent matters.
        gateway
            .step_streaming(&mut conversation, turn, |_| {})
            .await
            .unwrap_err();
        serving.join().unwrap()
    }

    pub fn gateway(address: &str) -> Gateway {
        let route = Route::Catalog(ModelRef::parse("compatible/qwen3:8b").unwrap());
        Gateway::connect_at(&route, Credential::None, Some(address)).unwrap()
    }
}

#[tokio::test]
async fn a_streamed_reply_arrives_in_fragments_and_ends_whole() {
    let (address, serving) = serve_once(&[
        r#"{"id":"c","object":"chat.completion.chunk","created":0,"model":"qwen3:8b","choices":[{"index":0,"delta":{"role":"assistant","content":"Most orders "},"finish_reason":null}]}"#,
        r#"{"id":"c","object":"chat.completion.chunk","created":0,"model":"qwen3:8b","choices":[{"index":0,"delta":{"content":"are **delivered**."},"finish_reason":null}]}"#,
        r#"{"id":"c","object":"chat.completion.chunk","created":0,"model":"qwen3:8b","choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}"#,
        r#"{"id":"c","object":"chat.completion.chunk","created":0,"model":"qwen3:8b","choices":[],"usage":{"prompt_tokens":120,"completion_tokens":9,"total_tokens":129}}"#,
        "[DONE]",
    ]);
    let gateway = gateway(&address);
    let mut conversation = Conversation::new();
    conversation.ask("How are orders doing?");
    let mut heard = Vec::new();
    let turn = Turn {
        preamble: "Answer briefly.",
        tools: &[],
        max_tokens: 200,
        effort: Effort::Usual,
    };
    let stepped = gateway
        .step_streaming(&mut conversation, turn, |fragment| match fragment {
            Heard::Said(words) => heard.push(words.to_owned()),
            Heard::Thought(_) => panic!("it didn't think"),
        })
        .await
        .unwrap();
    assert_eq!(heard, ["Most orders ", "are **delivered**."]);
    assert_eq!(stepped.text, "Most orders are **delivered**.");
    assert!(stepped.calls.is_empty());
    assert!(!stepped.cut);
    assert_eq!(stepped.spend.input_tokens, Some(120));
    assert_eq!(stepped.spend.output_tokens, Some(9));
    assert_eq!(conversation.len(), 2, "the reply joined the conversation");
    let sent = serving.join().unwrap();
    assert!(sent.contains(r#""stream":true"#), "{sent}");
}

#[tokio::test]
async fn a_streamed_reply_that_calls_a_tool_hands_back_the_call() {
    let (address, serving) = serve_once(&[
        r#"{"id":"c","object":"chat.completion.chunk","created":0,"model":"qwen3:8b","choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"describe_table","arguments":""}}]},"finish_reason":null}]}"#,
        r#"{"id":"c","object":"chat.completion.chunk","created":0,"model":"qwen3:8b","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"table\":\"public.orders\"}"}}]},"finish_reason":null}]}"#,
        r#"{"id":"c","object":"chat.completion.chunk","created":0,"model":"qwen3:8b","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}"#,
        "[DONE]",
    ]);
    let gateway = gateway(&address);
    let tools = [Tool::new(
        "describe_table",
        "Columns of a table.",
        &[("table", "schema.table")],
    )
    .unwrap()];
    let mut conversation = Conversation::new();
    conversation.ask("What is in orders?");
    let mut heard = 0;
    let turn = Turn {
        preamble: "Look things up.",
        tools: &tools,
        max_tokens: 200,
        effort: Effort::Usual,
    };
    let stepped = gateway
        .step_streaming(&mut conversation, turn, |_| heard += 1)
        .await
        .unwrap();
    assert_eq!(heard, 0, "no words, only a call");
    assert_eq!(stepped.calls.len(), 1);
    assert_eq!(stepped.calls[0].name(), "describe_table");
    assert_eq!(stepped.calls[0].text("table"), Some("public.orders"));
    serving.join().unwrap();
}

#[tokio::test]
async fn a_stream_cut_short_is_an_error() {
    let (address, serving) = serve_once(&[
        r#"{"id":"c","object":"chat.completion.chunk","created":0,"model":"qwen3:8b","choices":[{"index":0,"delta":{"role":"assistant","content":"Most "},"finish_reason":null}]}"#,
    ]);
    let gateway = gateway(&address);
    let mut conversation = Conversation::new();
    conversation.ask("How are orders doing?");
    let turn = Turn {
        preamble: "Answer briefly.",
        tools: &[],
        max_tokens: 200,
        effort: Effort::Usual,
    };
    let stepped = gateway
        .step_streaming(&mut conversation, turn, |_| {})
        .await;
    assert!(stepped.is_err(), "{stepped:?}");
    assert_eq!(conversation.len(), 1, "nothing joined the conversation");
    serving.join().unwrap();
}

#[tokio::test]
async fn thinking_is_heard_apart_from_the_reply_and_a_cut_reply_says_so() {
    let (address, serving) = serve_once(&[
        r#"{"id":"c","object":"chat.completion.chunk","created":0,"model":"qwen3:8b","choices":[{"index":0,"delta":{"role":"assistant","reasoning":"Orders has "},"finish_reason":null}]}"#,
        r#"{"id":"c","object":"chat.completion.chunk","created":0,"model":"qwen3:8b","choices":[{"index":0,"delta":{"reasoning":"a status."},"finish_reason":null}]}"#,
        r#"{"id":"c","object":"chat.completion.chunk","created":0,"model":"qwen3:8b","choices":[{"index":0,"delta":{"content":"Most are"},"finish_reason":null}]}"#,
        r#"{"id":"c","object":"chat.completion.chunk","created":0,"model":"qwen3:8b","choices":[{"index":0,"delta":{},"finish_reason":"length"}]}"#,
        "[DONE]",
    ]);
    let gateway = gateway(&address);
    let mut conversation = Conversation::new();
    conversation.ask("How are orders doing?");
    let (mut thought, mut said) = (String::new(), String::new());
    let turn = Turn {
        preamble: "Answer briefly.",
        tools: &[],
        max_tokens: 200,
        effort: Effort::Usual,
    };
    let stepped = gateway
        .step_streaming(&mut conversation, turn, |heard| match heard {
            Heard::Thought(words) => thought.push_str(words),
            Heard::Said(words) => said.push_str(words),
        })
        .await
        .unwrap();
    assert_eq!(thought, "Orders has a status.");
    assert_eq!(said, "Most are");
    assert_eq!(stepped.text, "Most are", "thinking isn't part of the reply");
    assert!(stepped.cut);
    serving.join().unwrap();
}

#[tokio::test]
async fn each_provider_is_asked_to_show_its_thinking() {
    let claude = sent_to("anthropic/claude-sonnet-5-5", &[], Effort::Usual).await;
    assert!(claude.contains(r#""display":"summarized""#), "{claude}");
    assert!(claude.contains(r#""max_tokens":8200"#), "{claude}");
    assert!(!claude.contains("cache_control"), "one request: {claude}");
    let openai = sent_to("openai/gpt-5", &[], Effort::Usual).await;
    assert!(openai.contains(r#""summary":"auto""#), "{openai}");
    let gemini = sent_to("gcp.gemini/gemini-2.5-pro", &[], Effort::Usual).await;
    assert!(gemini.contains(r#""includeThoughts":true"#), "{gemini}");
}

#[tokio::test]
async fn a_conversation_with_tools_is_kept_by_the_provider_between_steps() {
    let tools = [Tool::new("find_tables", "Finds tables.", &[("words", "words")]).unwrap()];
    let claude = sent_to("anthropic/claude-sonnet-5-5", &tools, Effort::High).await;
    // Once after the rules, which the next question sends again, and once
    // at the end, which the next step does.
    let rules = claude.split(r#""system":["#).nth(1).unwrap();
    let rules = rules.split(']').next().unwrap();
    assert!(rules.contains("cache_control"), "{claude}");
    assert_eq!(claude.matches("cache_control").count(), 2, "{claude}");
}

#[tokio::test]
async fn claude_alone_is_told_how_hard_to_think() {
    let low = sent_to("anthropic/claude-sonnet-5-5", &[], Effort::Low).await;
    assert!(low.contains(r#""effort":"low""#), "{low}");
    assert!(
        low.contains(r#""display":"summarized""#),
        "still shown: {low}"
    );
    let high = sent_to("anthropic/claude-haiku-5-5", &[], Effort::High).await;
    assert!(high.contains(r#""effort":"high""#), "{high}");
    for (model, effort) in [
        ("anthropic/claude-sonnet-5-5", Effort::Usual),
        ("anthropic/claude-haiku-4-5", Effort::Low), // takes none
        ("openai/gpt-5", Effort::Low),
        ("gcp.gemini/gemini-2.5-pro", Effort::Low),
    ] {
        let sent = sent_to(model, &[], effort).await;
        assert!(!sent.contains("effort"), "{model}: {sent}");
    }
}

/// A `LiteLLM` proxy is asked as OpenAI is, at the address given, and a
/// reply that doesn't say its cost is priced as its maker lists the model.
#[tokio::test]
async fn a_proxy_answers_at_its_own_address() {
    use sequelizer_ai::{Credential, Gateway, ModelRef, Route, check_model};

    let (address, serving) = serve_once(&[
        r#"{"id":"1","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"role":"assistant","content":"Fine."},"finish_reason":null}]}"#,
        r#"{"id":"1","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}"#,
        r#"{"id":"1","object":"chat.completion.chunk","created":1,"model":"m","choices":[],"usage":{"prompt_tokens":1000,"completion_tokens":100,"total_tokens":1100}}"#,
        "[DONE]",
    ]);
    let id = check_model("anthropic").unwrap().id();
    let route = Route::Catalog(ModelRef::parse(&format!("litellm/anthropic/{id}")).unwrap());
    let gateway = Gateway::connect_at(&route, Credential::None, Some(&address)).unwrap();
    let mut conversation = Conversation::new();
    conversation.ask("How are orders doing?");
    let turn = Turn {
        preamble: "Answer briefly.",
        tools: &[],
        max_tokens: 200,
        effort: Effort::Usual,
    };
    let stepped = gateway
        .step_streaming(&mut conversation, turn, |_| {})
        .await
        .unwrap();
    assert_eq!(stepped.text, "Fine.");
    assert!(stepped.spend.cost_usd.unwrap() > 0.);
    let sent = serving.join().unwrap();
    assert!(sent.contains(&format!("anthropic/{id}")), "{sent}");
}

/// Ollama is told how much to read: left to itself it takes 4,096 tokens on
/// most Macs and drops the start of what it was sent. Its own API is the one
/// that can be told, and answers a line at a time.
#[tokio::test]
async fn ollama_is_asked_to_read_all_of_it() {
    use sequelizer_ai::{Credential, Gateway, ModelRef, Route};

    let sent = async |question: &str| {
        let (address, serving) = serve_lines(&[
            r#"{"model":"m","message":{"role":"assistant","content":"","thinking":"Hm."},"done":false}"#,
            r#"{"model":"m","message":{"role":"assistant","content":"Fine."},"done":false}"#,
            r#"{"model":"m","message":{"role":"assistant","content":""},"done":true,"done_reason":"stop","prompt_eval_count":120,"eval_count":9}"#,
        ]);
        let route = Route::Catalog(ModelRef::parse("ollama/qwen3.5:9b").unwrap());
        let gateway = Gateway::connect_at(&route, Credential::None, Some(&address)).unwrap();
        let tools = [Tool::new("find_tables", "Finds tables.", &[("words", "words")]).unwrap()];
        let mut conversation = Conversation::new();
        conversation.ask(question);
        let turn = Turn {
            preamble: "Answer briefly.",
            tools: &tools,
            max_tokens: 200,
            effort: Effort::Usual,
        };
        let mut thought = String::new();
        let stepped = gateway
            .step_streaming(&mut conversation, turn, |heard| {
                if let Heard::Thought(words) = heard {
                    thought.push_str(words);
                }
            })
            .await
            .unwrap();
        assert_eq!(stepped.text, "Fine.");
        assert_eq!(thought, "Hm.");
        assert_eq!(stepped.spend.input_tokens, Some(120));
        assert_eq!(stepped.spend.cost_usd, None);
        serving.join().unwrap()
    };
    let short = sent("How are orders doing?").await;
    assert!(short.contains(r#""num_ctx":16384"#), "{short}");
    assert!(short.contains(r#""truncate":false"#), "{short}");
    assert!(short.contains("find_tables"), "{short}");
    let long = sent(&"orders ".repeat(8_000)).await;
    assert!(long.contains(r#""num_ctx":32768"#));
}

/// The check gives a model on the person's own server a tool, so one that
/// can't call any is found out before it is kept.
#[tokio::test]
async fn a_check_finds_out_whether_a_local_model_takes_tools() {
    use sequelizer_ai::{Credential, Gateway, ModelRef, Route};

    let (address, serving) = serve_lines(&[
        r#"{"model":"m","message":{"role":"assistant","content":"OK"},"done":true,"done_reason":"stop"}"#,
    ]);
    let route = Route::Catalog(ModelRef::parse("ollama/qwen3.5:9b").unwrap());
    let gateway = Gateway::connect_at(&route, Credential::None, Some(&address)).unwrap();
    assert_eq!(&*gateway.check().await.unwrap().reply, "OK");
    let sent = serving.join().unwrap();
    assert!(sent.contains("no_tool"), "{sent}");
    assert!(sent.contains(r#""num_ctx":16384"#), "{sent}");
}
