//! Between the helper another AI app started and the open Sequelizer: one
//! line there, one line back, over a socket only the person can use. The
//! helper may be older than the app (the app was updated meanwhile), so
//! each reads what it knows of a line and passes over the rest.

use std::fmt::Write as _;

use sequelizer_engine::json::{self, Value, quoted};

use crate::{Call, Said, find};

/// The longest line either side takes.
pub const LONGEST: u64 = 1024 * 1024;

/// What the helper asks the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asked {
    /// An app connected: said once, on a line kept open while it is.
    Here(Box<str>),
    /// An app calls a tool.
    Tool(Request),
}

/// One call, as the app gets it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// The app that asks, as it named itself.
    pub app: Box<str>,
    pub tool: Box<str>,
    arguments: Vec<(Box<str>, Box<str>)>,
}

impl Request {
    /// As [`Call::argument`].
    #[must_use]
    pub fn argument(&self, name: &str) -> Option<&str> {
        find(&self.arguments, name)
    }
}

/// The line that says `app` is connected.
#[must_use]
pub fn here(app: &str) -> String {
    format!("{{\"app\":{}}}", quoted(app))
}

/// The line that passes `call` on for `app`.
#[must_use]
pub fn ask(app: &str, call: &Call) -> String {
    let mut arguments = String::new();
    for (i, (name, value)) in call.arguments.iter().enumerate() {
        let comma = if i == 0 { "" } else { "," };
        // Writing to a String cannot fail.
        write!(arguments, "{comma}{}:{}", quoted(name), quoted(value)).unwrap_or_default();
    }
    format!(
        "{{\"app\":{},\"tool\":{},\"arguments\":{{{arguments}}}}}",
        quoted(app),
        quoted(&call.tool)
    )
}

/// What a line from the helper asks, if it is one.
#[must_use]
pub fn asked(line: &str) -> Option<Asked> {
    let line = json::read(line)?;
    let app = line.get("app")?.text()?;
    let Some(tool) = line.get("tool") else {
        return Some(Asked::Here(app.into()));
    };
    let arguments = match line.get("arguments") {
        Some(Value::Object(members)) => members
            .iter()
            .filter_map(|(key, value)| Some((key.clone(), value.text()?.into())))
            .collect(),
        _ => Vec::new(),
    };
    Some(Asked::Tool(Request {
        app: app.into(),
        tool: tool.text()?.into(),
        arguments,
    }))
}

/// The line the app answers with.
#[must_use]
pub fn answer(said: &Said) -> String {
    format!(
        "{{\"text\":{},\"failed\":{}}}",
        quoted(&said.text),
        said.failed
    )
}

/// What the app answered, if `line` is an answer.
#[must_use]
pub fn answered(line: &str) -> Option<Said> {
    let line = json::read(line)?;
    Some(Said {
        text: line.get("text")?.text()?.to_owned(),
        failed: line.get("failed").and_then(Value::text) == Some("true"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Heard, Session};

    #[test]
    fn a_call_arrives_as_it_was_asked() {
        let heard = Session::default().hear(
            r#"{"id":7,"method":"tools/call","params":{"name":"explain","arguments":{"database":"shop","sql":"SELECT\n\"é\""}}}"#,
        );
        let Heard::Call(call) = heard else {
            panic!("{heard:?}");
        };
        let line = ask("Claude \"Code\"", &call);
        assert!(!line.contains('\n'));
        let Some(Asked::Tool(request)) = asked(&line) else {
            panic!("{line}");
        };
        assert_eq!(&*request.app, "Claude \"Code\"");
        assert_eq!(&*request.tool, "explain");
        assert_eq!(request.argument("sql"), Some("SELECT\n\"é\""));
        assert_eq!(request.argument("words"), None);
        assert_eq!(asked(&here("Cursor")), Some(Asked::Here("Cursor".into())));
    }

    #[test]
    fn an_answer_arrives_as_it_was_said() {
        for said in [Said::ok("a\tb\n".to_owned()), Said::failed("no")] {
            assert_eq!(answered(&answer(&said)), Some(said));
        }
    }

    #[test]
    fn a_line_that_is_neither_is_nothing() {
        for bad in ["", "{", "[]", "{\"tool\":\"explain\"}", "{\"app\":{}}"] {
            assert_eq!(asked(bad), None, "{bad}");
            assert_eq!(answered(bad), None, "{bad}");
        }
    }
}
