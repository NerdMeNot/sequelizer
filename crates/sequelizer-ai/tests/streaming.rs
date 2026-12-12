//! A streamed step against a stand-in for Ollama on this machine (its
//! OpenAI-compatible `/v1/chat/completions`, as server-sent events): the
//! reply's words arrive fragment by fragment, and the step ends with the
//! whole reply, as an unstreamed one would.

use sequelizer_ai::{Conversation, Tool, Turn};

use server::{gateway, serve_once};

#[cfg(test)]
mod server {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::thread;

    use sequelizer_ai::{Credential, Gateway, ModelRef, Route};

    /// Serves one chat request with `records`, each one event, and returns
    /// the request's body.
    pub fn serve_once(records: &'static [&'static str]) -> (String, thread::JoinHandle<String>) {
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
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            for record in records {
                write!(stream, "data: {record}\n\n").unwrap();
                stream.flush().unwrap();
            }
            String::from_utf8(body).unwrap()
        });
        (address, serving)
    }

    pub fn gateway(address: &str) -> Gateway {
        let route = Route::Catalog(ModelRef::parse("ollama/qwen3:8b").unwrap());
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
    };
    let stepped = gateway
        .step_streaming(&mut conversation, turn, |fragment| {
            heard.push(fragment.to_owned());
        })
        .await
        .unwrap();
    assert_eq!(heard, ["Most orders ", "are **delivered**."]);
    assert_eq!(stepped.text, "Most orders are **delivered**.");
    assert!(stepped.calls.is_empty());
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
    };
    let stepped = gateway
        .step_streaming(&mut conversation, turn, |_| {})
        .await;
    assert!(stepped.is_err(), "{stepped:?}");
    assert_eq!(conversation.len(), 1, "nothing joined the conversation");
    serving.join().unwrap();
}
