//! SQL written or changed by the AI in the editor, where it stands.

use gpui::{App, Context, Entity, Focusable as _, Window, prelude::*};

use super::assistant::edit::{EditEvent, InlineEdit};
use super::{Shell, assistant};
use crate::editor::SqlEditor;

impl Shell {
    /// "Explain this error": asked of the statement that failed, in a
    /// conversation about its query tab.
    pub(super) fn explain_error(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let message = self
            .active_tab()
            .and_then(|tab| tab.shown().read(cx).error_message())
            .map(|message| format!("Explain this error: {message}"));
        if let Some(question) = message {
            self.ask_about_query(window, cx);
            self.ask_assistant(&question, window, cx);
        }
    }

    /// Whether what stands where a statement goes in `editor` is plain
    /// words, which ⌘↵ writes as SQL there.
    pub(super) fn writes_here(&self, editor: &Entity<SqlEditor>, cx: &App) -> bool {
        self.ai_on(cx) && editor.read(cx).sentence().is_some()
    }

    /// ⇧⌘I: opens the inline edit above the statement under the cursor,
    /// or the selection. Again, or on a tab without SQL, closes it,
    /// undoing a change it shows. Where plain words stand, it asks for
    /// them at once; where nothing does, it writes a new statement.
    pub(super) fn edit_with_ai(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ai_on(cx) {
            return;
        }
        if self.editing.is_some() {
            self.close_edit(false, window, cx);
            return;
        }
        let Some(tab) = self.active_tab().filter(|tab| tab.object.is_none()) else {
            return;
        };
        let (number, editor) = (tab.number, Entity::clone(&tab.editor));
        // No statement there: the bar writes a new one at the cursor.
        let (range, words) = {
            let editor = editor.read(cx);
            let words = editor.sentence().is_some();
            let range = editor.statement().unwrap_or_else(|| editor.at_cursor());
            (range, words)
        };
        let assistant = self.assistant.read(cx);
        let Some(place) = assistant.place().cloned() else {
            return;
        };
        let (catalog, reading) = (assistant.catalog(), assistant.reads_tables());
        // The statement's text, kept to check it hasn't changed when the
        // change is shown.
        let before = editor.read(cx).slice(range.clone()).to_owned();
        let start = range.start;
        // A queue handle: the bar plans each change on it.
        let connection = self.link.connection().cloned();
        let edit = cx.new(|cx| {
            let edit = InlineEdit::new(place, catalog, range, &before, window, cx)
                .with_connection(connection)
                .while_reading(reading);
            if words || before.trim().is_empty() {
                edit.writing(cx)
            } else {
                edit
            }
        });
        let events = cx.subscribe_in(
            &edit,
            window,
            move |shell, edit, event: &EditEvent, window, cx| match event {
                EditEvent::Propose {
                    range,
                    before,
                    after,
                } => {
                    let shown = shell.edit_editor().is_some_and(|editor| {
                        editor.update(cx, |editor, cx| {
                            editor.propose(range.clone(), before, after, cx)
                        })
                    });
                    if !shown {
                        edit.update(cx, InlineEdit::stale);
                    }
                }
                EditEvent::Keep => shell.close_edit(true, window, cx),
                EditEvent::Close => shell.close_edit(false, window, cx),
            },
        );
        editor.update(cx, |editor, cx| {
            editor.open_room(start, assistant::edit::ROOM_ROWS, edit.clone().into(), cx);
        });
        edit.read(cx).focus_handle(cx).focus(window, cx);
        if words {
            edit.update(cx, |edit, cx| edit.ask(before.trim(), false, cx));
        }
        self.editing = Some((number, edit, events));
        cx.notify();
    }

    /// "Fix it": the inline edit on the statement that failed, asked to
    /// fix the error.
    pub(super) fn fix_error(&mut self, words: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.is_some() {
            self.close_edit(false, window, cx);
        }
        // The statement that failed: where the server placed its error,
        // else the start of the one that failed in a run of several.
        if let Some(tab) = self.active_tab() {
            let failed = tab.batch.failed_at();
            tab.editor.update(cx, |editor, cx| {
                if let Some(start) = failed {
                    editor.go_to(start, cx);
                }
                editor.go_to_error(cx);
            });
        }
        self.edit_with_ai(window, cx);
        if let Some((_, edit, _)) = &self.editing {
            edit.update(cx, |edit, cx| edit.ask(words, false, cx));
        }
    }

    /// The editor the inline edit is open on.
    pub(super) fn edit_editor(&self) -> Option<Entity<SqlEditor>> {
        let (number, ..) = self.editing.as_ref()?;
        self.tabs
            .iter()
            .find(|tab| tab.number == *number)
            .map(|tab| Entity::clone(&tab.editor))
    }

    /// Closes the inline edit, keeping the change it shows or undoing it.
    pub(super) fn close_edit(&mut self, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.edit_editor();
        self.editing = None;
        if let Some(editor) = editor {
            editor.update(cx, |editor, cx| {
                if keep {
                    editor.keep(cx);
                } else {
                    editor.reject(cx);
                }
                editor.close_room(cx);
                editor.focus_handle(cx).focus(window, cx);
            });
        }
        cx.notify();
    }
}
