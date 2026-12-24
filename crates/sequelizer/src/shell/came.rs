//! Where a tab was opened from, when that was a conversation in Converse:
//! a bar under the tabs that says which, what is here, and leads back. A
//! screen changes only when the person asks to go, and going back is one
//! press.

use gpui::{Context, Div, SharedString, Window, div, prelude::*, px, rgb};

use super::Shell;
use crate::assets::Icon;
use crate::theme::Palette;
use crate::theme::size::{ICON, PAGE, S1, S2, TOOLBAR};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, icon};

/// The longest question the bar repeats, in characters.
const LONGEST: usize = 64;

/// The conversation a tab was opened from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CameFrom {
    /// Its thread on disk, once it has one.
    thread: Option<i64>,
    /// What the bar says.
    words: SharedString,
}

/// `From “Why did refunds jump?”. The carrier column is here.`
fn words(asked: &str, column: Option<&str>) -> String {
    let first = asked.lines().next().unwrap_or_default().trim();
    let short = match first.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}…", first.get(..end).unwrap_or(first).trim_end()),
        None => first.to_owned(),
    };
    let here = column.map(|column| format!(" The {column} column is here."));
    format!("From “{short}”.{}", here.unwrap_or_default())
}

impl Shell {
    /// Opens something from the conversation with `open`; when that was
    /// pressed in Converse, the tab it lands on says so. Beside the tabs,
    /// the conversation is still in view: nothing to go back to.
    pub(super) fn opened_by_answer(
        &mut self,
        column: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
        open: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>),
    ) {
        let came = self.converse_shown().then(|| {
            let assistant = self.assistant.read(cx);
            assistant.began_with().map(|asked| CameFrom {
                thread: assistant.thread(),
                words: words(asked, column).into(),
            })
        });
        open(self, window, cx);
        // Admin and the lists aren't tabs, and have their own way back.
        if self.surface == sequelizer_engine::Surface::Work
            && let Some(came) = came.flatten()
            && let Some(tab) = self.tabs.get_mut(self.active)
        {
            tab.came = Some(came);
            cx.notify();
        }
    }

    /// Back to the conversation the tab in front came from: the one it
    /// was, whatever has been opened in Converse since.
    fn back_to_conversation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let came = self
            .tabs
            .get_mut(self.active)
            .and_then(|tab| tab.came.take());
        let Some(came) = came else { return };
        self.open_converse(window, cx);
        if let Some(thread) = came.thread
            && self.assistant.read(cx).thread() != Some(thread)
        {
            self.assistant
                .update(cx, |assistant, cx| assistant.open_thread(thread, cx));
            self.converse_afresh(window, cx);
        }
    }

    /// The bar over a tab opened from a conversation, while AI is on:
    /// without it there is nowhere to go back to.
    pub(super) fn came_bar(&self, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let came = self.active_tab()?.came.as_ref()?;
        self.ai_on(cx).then(|| {
            div()
                .debug_selector(|| "came-from".to_owned())
                .flex_none()
                .h(px(TOOLBAR))
                .pl(px(PAGE))
                .pr(px(S2 + S1))
                .flex()
                .items_center()
                .gap(px(S2))
                .bg(rgb(palette.dock))
                .text_color(rgb(palette.chip_text))
                .child(icon(Icon::Chat, ICON, palette.chip_text))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .body()
                        // The words are shared: a cheap reference.
                        .child(SharedString::clone(&came.words)),
                )
                .child(
                    Button::new("came-back", "Back to it")
                        .kind(Kind::Quiet)
                        .icon(Icon::Back)
                        .render(palette)
                        .debug_selector(|| "came-back".to_owned())
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.back_to_conversation(window, cx);
                        })),
                )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_names_the_question_and_what_is_here() {
        assert_eq!(
            words("Why did refunds jump?", Some("carrier")),
            "From “Why did refunds jump?”. The carrier column is here."
        );
        assert_eq!(words("  Sales\nper week ", None), "From “Sales”.");
        // Cut by characters, never inside one.
        let long = "é".repeat(80);
        assert_eq!(
            words(&long, None),
            format!("From “{}…”.", "é".repeat(LONGEST))
        );
    }
}
