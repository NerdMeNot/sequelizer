//! Where a tab was opened from, when that was a conversation in Converse:
//! a bar under the tabs that says which, what is here, and leads back. A
//! screen changes only when the person asks to go, and going back is one
//! press.

use gpui::{Context, Div, SharedString, Window, div, prelude::*, px, rgb};

use super::Shell;
use super::assistant::changed_said;
use crate::assets::Icon;
use crate::editor::SqlEditor;
use crate::theme::size::{ICON, LIST, PAGE, S2, S3, TOOLBAR};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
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

/// `From “Why did refunds jump?”. The carrier column is here.`: `here`
/// says what is, in a sentence.
fn words(asked: &str, here: Option<&str>) -> String {
    let first = asked.lines().next().unwrap_or_default().trim();
    let short = match first.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}…", first.get(..end).unwrap_or(first).trim_end()),
        None => first.to_owned(),
    };
    let here = here.map(|here| format!(" {here}"));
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
        let here = column.map(|column| format!("The {column} column is here."));
        let came = self.came_from(here.as_deref(), cx);
        open(self, window, cx);
        // The full pages and the lists aren't tabs, and have their own way back.
        if self.surface == sequelizer_engine::Surface::Work
            && let Some(came) = came
            && let Some(tab) = self.tabs.get_mut(self.active)
        {
            tab.came = Some(came);
            cx.notify();
        }
    }

    /// An answer's query in a tab of its own, called what its card is. What
    /// the person changes in it is marked, and may go back.
    pub(super) fn open_answer(
        &mut self,
        name: &SharedString,
        sql: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.opened_by_answer(None, window, cx, |shell, window, cx| {
            shell.new_tab(sql, window, cx);
        });
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.title = Some(SharedString::clone(name)); // a cheap reference
            if tab.came.is_some() {
                tab.editor.update(cx, SqlEditor::mark_from_here);
            }
            // `SEQUELIZER_DEV_ASK_OPEN=query:<line>`: added over the last.
            let open = std::env::var("SEQUELIZER_DEV_ASK_OPEN");
            if let Some(line) = open.as_deref().ok().and_then(|o| o.strip_prefix("query:")) {
                let (first, last) = sql.rsplit_once('\n').unwrap_or((sql, ""));
                let changed = format!("{first}\n{line}\n{last}");
                tab.editor
                    .update(cx, |editor, cx| editor.replace_all(&changed, cx));
            }
            cx.notify();
        }
    }

    /// The query in front, as the person changed it, run in the
    /// conversation it came from. The tab stays, its changes now sent.
    fn send_version_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let editor = tab.editor.read(cx);
        let (Some(came), Some(before)) = (&tab.came, editor.marked_from()) else {
            return;
        };
        // Several statements: the one the cursor is in.
        let text = editor.text();
        let several = sequelizer_sql::statements(self.source.dialect, text).len() > 1;
        let own = editor.statement().filter(|_| several);
        let after = own.map_or(text, |range| editor.slice(range));
        // Each outlives this look at the tab.
        let (came, name) = (came.clone(), tab.name());
        let (before, after) = (before.to_owned(), after.to_owned());
        tab.editor.update(cx, SqlEditor::mark_from_here);
        self.back_to(&came, window, cx);
        self.assistant.update(cx, |assistant, cx| {
            assistant.send_back(&before, &after, &name, cx);
        });
    }

    /// The conversation shown in Converse, for what is opened from it now;
    /// `here` says what it finds there. `None` from anywhere else.
    pub(super) fn came_from(&self, here: Option<&str>, cx: &gpui::App) -> Option<CameFrom> {
        let assistant = self.assistant.read(cx);
        let asked = assistant.began_with().filter(|_| self.converse_shown())?;
        Some(CameFrom {
            thread: assistant.thread(),
            words: words(&asked, here).into(),
        })
    }

    /// Back to the conversation the tab in front came from.
    fn back_to_conversation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let came = self
            .tabs
            .get_mut(self.active)
            .and_then(|tab| tab.came.take());
        if let Some(came) = came {
            self.back_to(&came, window, cx);
        }
    }

    /// Back to a conversation: the one it was, whatever has been opened in
    /// Converse since.
    pub(super) fn back_to(&mut self, came: &CameFrom, window: &mut Window, cx: &mut Context<Self>) {
        self.open_converse(window, cx);
        if let Some(thread) = came.thread
            && self.assistant.read(cx).thread() != Some(thread)
        {
            self.assistant
                .update(cx, |assistant, cx| assistant.open_thread(thread, cx));
            self.converse_afresh(window, cx);
        }
    }

    /// Back where what is shown was opened from (⌘[): what the bar over it
    /// leads to. Nowhere, with no bar.
    pub(super) fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let palette = theme::palette(cx);
        if self.questions_shown() {
            let view = &self.questions.view;
            if view.read(cx).is_looking_into() {
                view.update(cx, super::questions::Questions::back);
            } else if self.question_came_bar(palette, cx).is_some() {
                self.leave_question(window, cx);
            }
        } else if self.dashboards_shown() {
            if self.dashboard_came_bar(palette, cx).is_some() {
                self.leave_dashboard(window, cx);
            }
        } else if self.optimise_shown() {
            if self.slow_bar(palette, cx).is_some() {
                self.back_from_slow(window, cx);
            }
        } else if self.monitor_shown() {
            if self.monitor_came_bar(palette, cx).is_some() {
                self.leave_monitor(window, cx);
            }
        } else if !self.converse_shown() {
            self.go_back_from_tab(window, cx);
        }
    }

    /// The same, for the tab in front: its first bar's way.
    fn go_back_from_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        if tab.came.is_some() && self.ai_on(cx) {
            self.back_to_conversation(window, cx);
        } else if tab.from.is_some() {
            self.back_to_optimise(window, cx);
        } else if tab.ends.is_some() {
            self.open_monitor(window, cx);
        } else if let Some(name) = tab.comments.clone() {
            // Its own copy: the tab may be left.
            self.show_meaning_of(&name, window, cx);
        }
    }

    /// The bar over a tab opened from a conversation.
    pub(super) fn came_bar(&self, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let tab = self.active_tab()?;
        let came = tab.came.as_ref()?;
        let changed = changed_said(tab.editor.read(cx).changed_lines());
        let Some(changed) = changed.filter(|_| self.ai_on(cx)) else {
            return self.way_back(came, palette, cx, Self::back_to_conversation);
        };
        let words = format!("{} {changed}", came.words).into();
        let bar = bar_back(Icon::Chat, words, palette, cx, Self::back_to_conversation);
        Some(
            bar.child(
                Button::new("came-send", "Send my version back")
                    .kind(Kind::Primary)
                    .render(palette)
                    .debug_selector(|| "came-send".to_owned())
                    .on_click(cx.listener(|shell, _, window, cx| {
                        shell.send_version_back(window, cx);
                    })),
            ),
        )
    }

    /// Tells each section whether a bar is laid over its page, just before
    /// they are drawn: the window alone knows where one was opened from.
    pub(super) fn leave_room_for_bars(&self, palette: &Palette, cx: &mut Context<Self>) {
        let question = self.question_came_bar(palette, cx).is_some();
        let dashboard = self.dashboard_came_bar(palette, cx).is_some();
        let slow = self.slow_bar(palette, cx).is_some();
        self.questions
            .view
            .update(cx, |view, _| view.leave_room(question));
        self.dashboards
            .view
            .update(cx, |view, _| view.leave_room(dashboard));
        self.optimise
            .view
            .update(cx, |view, _| view.leave_room(slow));
        let monitor = self.monitor_came_bar(palette, cx).is_some();
        self.monitor
            .view
            .update(cx, |view, _| view.leave_room(monitor));
    }

    /// Shows conversation `id` in Converse.
    pub(super) fn show_conversation(
        &mut self,
        id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_converse(window, cx);
        self.assistant
            .update(cx, |assistant, cx| assistant.open_thread(id, cx));
        self.converse_afresh(window, cx);
    }

    /// A bar that says which conversation led here, and `back` to it, while
    /// AI is on: without it there is nowhere to go back to.
    pub(super) fn way_back(
        &self,
        came: &CameFrom,
        palette: &Palette,
        cx: &Context<Self>,
        back: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Option<Div> {
        // The words are shared: a cheap reference.
        let words = SharedString::clone(&came.words);
        self.ai_on(cx)
            .then(|| bar_back(Icon::Chat, words, palette, cx, back))
    }
}

/// A section's view with `bar` over its page, beside its list: the view
/// leaves the room.
pub(super) fn over_page(bar: Option<Div>, list_open: bool, view: impl IntoElement) -> Div {
    let list = if list_open { LIST } else { 0. };
    div()
        .flex_1()
        .min_w_0()
        .h_full()
        .relative()
        .child(view)
        .children(bar.map(|bar| bar.absolute().top_0().left(px(list)).right_0()))
}

/// A bar under the tabs that says where one came from, and `back` to it.
pub(super) fn bar_back(
    which: Icon,
    words: SharedString,
    palette: &Palette,
    cx: &Context<Shell>,
    back: impl Fn(&mut Shell, &mut Window, &mut Context<Shell>) + 'static,
) -> Div {
    div()
        .debug_selector(|| "came-from".to_owned())
        .flex_none()
        .h(px(TOOLBAR))
        .pl(px(PAGE))
        .pr(px(S3))
        .flex()
        .items_center()
        .gap(px(S2))
        .bg(rgb(palette.dock))
        .text_color(rgb(palette.chip_text))
        .child(icon(which, ICON, palette.chip_text))
        .child(div().flex_1().min_w_0().truncate().body().child(words))
        .child(
            Button::new("came-back", "Back to it")
                .kind(Kind::Quiet)
                .icon(Icon::Back)
                .render(palette)
                .debug_selector(|| "came-back".to_owned())
                .on_click(cx.listener(move |shell, _, window, cx| {
                    back(shell, window, cx);
                })),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_names_the_question_and_what_is_here() {
        assert_eq!(
            words("Why did refunds jump?", Some("The carrier column is here.")),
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
