//! Try a model from the terminal, with its key from the environment:
//!
//! ```sh
//! ANTHROPIC_API_KEY=... cargo run -p sequelizer-ai --example ask -- anthropic/claude-sonnet-5-5 "What is a BRIN index?"
//! cargo run -p sequelizer-ai --example ask -- ollama/qwen3:4b "What is a BRIN index?"
//! ```

use std::io::Write as _;
use std::process::ExitCode;

use sequelizer_ai::{Ask, Credential, Gateway, ModelRef, Route};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [reference, prompt] = args.as_slice() else {
        return fail("usage: ask <vendor/model> <prompt>");
    };
    match run(reference, prompt).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => fail(&error.to_string()),
    }
}

async fn run(reference: &str, prompt: &str) -> Result<(), sequelizer_ai::Error> {
    let route = Route::Catalog(ModelRef::parse(reference)?);
    let gateway = Gateway::connect(&route, Credential::Environment)?;
    let answer = gateway
        .ask(
            &Ask::new(prompt)
                .with_preamble("You are a concise PostgreSQL expert.")
                .with_max_tokens(512),
        )
        .await?;
    let cost = answer
        .spend
        .cost_usd
        .map_or_else(|| "unpriced".to_owned(), |usd| format!("${usd:.5}"));
    let report = format!(
        "{}\n\n— {} in / {} out tokens, {cost}\n",
        answer.text,
        answer.spend.input_tokens.unwrap_or_default(),
        answer.spend.output_tokens.unwrap_or_default(),
    );
    // A closed stdout is not worth a panic in an example.
    std::io::stdout().write_all(report.as_bytes()).ok();
    Ok(())
}

fn fail(message: &str) -> ExitCode {
    std::io::stderr()
        .write_all(format!("{message}\n").as_bytes())
        .ok();
    ExitCode::FAILURE
}
