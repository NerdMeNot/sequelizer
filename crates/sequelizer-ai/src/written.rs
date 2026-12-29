//! Calls a model writes out as words. A small one, told that it may call
//! no more tools, can type the call all the same: that is no answer, and
//! never a person's to read.

const OPENS: &str = "<tool_call>";
const CLOSES: &str = "</tool_call>";

/// `text` without the calls written in it.
pub(crate) fn without_calls(mut text: String) -> String {
    while let Some(from) = text.find(OPENS) {
        let rest = text.get(from..).unwrap_or_default();
        let to = rest
            .find(CLOSES)
            .map_or(text.len(), |at| from + at + CLOSES.len());
        text.replace_range(from..to, "");
    }
    text
}

/// Lets a reply's words through as they arrive, up to a call written out:
/// what follows one is left for the whole reply to say.
#[derive(Debug, Default)]
pub(crate) struct Sieve {
    shut: bool,
}

impl Sieve {
    /// What of `fragment` may be heard.
    pub(crate) fn pass<'a>(&mut self, fragment: &'a str) -> &'a str {
        if self.shut {
            return "";
        }
        fragment.split_once(OPENS).map_or(fragment, |(before, _)| {
            self.shut = true;
            before
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_written_out_is_no_words() {
        let call = "<tool_call>\n<function=describe_table>\n</function>\n</tool_call>";
        let without = |text: &str| without_calls(text.to_owned());
        assert_eq!(without(call), "");
        assert_eq!(without(&format!("Let me look.\n{call}")), "Let me look.\n");
        assert_eq!(without(&format!("{call}{call}Done.")), "Done.");
        assert_eq!(without("Cut off: <tool_call>\n<func"), "Cut off: ");
        assert_eq!(without("a < b, née"), "a < b, née");
    }

    #[test]
    fn nothing_of_it_is_heard_as_it_arrives() {
        let mut sieve = Sieve::default();
        assert_eq!(sieve.pass("Let me look. "), "Let me look. ");
        assert_eq!(sieve.pass("So <tool_call>\n"), "So ");
        assert_eq!(sieve.pass("<function=facts>"), "");
    }
}
