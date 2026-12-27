//! What was run and saved before, and putting it back to work.

use gpui::{Context, Entity, Focusable as _, SharedString, Subscription, Window, prelude::*};
use sequelizer_store::Scope;

use super::history::{HistoryEvent, HistoryList, HistoryPreview, PreviewEvent};
use super::saved::{SavedEvent, SavedList};
use super::{QueryTab, Shell, kept, unread_source};

impl Shell {
    /// The History list and its card, and what their clicks do.
    pub(super) fn history_views(
        window: &Window,
        cx: &mut Context<Self>,
    ) -> (
        Entity<HistoryList>,
        Subscription,
        Entity<HistoryPreview>,
        Subscription,
    ) {
        let list = cx.new(HistoryList::new);
        let preview = cx.new(|cx| HistoryPreview::new(unread_source(), cx));
        let list_events = cx.subscribe_in(
            &list,
            window,
            |shell, list, event: &HistoryEvent, window, cx| match event {
                HistoryEvent::Picked => shell.preview_picked(list, window, cx),
                HistoryEvent::Listed => shell.dev_history(list, window, cx),
                HistoryEvent::Forgot => shell.preview.update(cx, HistoryPreview::close),
            },
        );
        let preview_events = cx.subscribe_in(
            &preview,
            window,
            |shell, _, event: &PreviewEvent, window, cx| {
                if let PreviewEvent::Step(forward) = event {
                    let forward = *forward;
                    shell.history.update(cx, |list, cx| list.step(forward, cx));
                    return;
                }
                shell.history.update(cx, HistoryList::unpick);
                match event {
                    PreviewEvent::Step(_) => {}
                    PreviewEvent::Add(sql) => shell.add_to_query(sql, window, cx),
                    PreviewEvent::Open(sql) => shell.new_tab(sql, window, cx),
                    PreviewEvent::Closed => shell.show_tab(shell.active, window, cx),
                }
            },
        );
        (list, list_events, preview, preview_events)
    }

    /// Shows History's picked entry in the card, its Add aimed at the
    /// active query tab.
    pub(super) fn preview_picked(
        &self,
        list: &Entity<HistoryList>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The card keeps its own copy: the list is read again as statements run.
        let Some(entry) = list.read(cx).picked().cloned() else {
            return;
        };
        let target = self
            .active_tab()
            .filter(|tab| tab.object.is_none())
            .map(QueryTab::name);
        self.preview.update(cx, |card, cx| {
            card.show(entry, target, cx);
            card.focus_handle(cx).focus(window, cx);
        });
    }

    /// Adds `sql` to the end of the active query tab, leaving what is
    /// written there as it was; a new tab when the active one isn't a query.
    pub(super) fn add_to_query(&mut self, sql: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self
            .active_tab()
            .filter(|tab| tab.object.is_none())
            .map(|tab| tab.editor.clone())
        else {
            self.new_tab(sql, window, cx);
            return;
        };
        editor.update(cx, |editor, cx| {
            editor.append(sql, cx);
            editor.focus_handle(cx).focus(window, cx);
        });
        cx.notify();
    }

    /// The Saved list, and what its clicks do.
    pub(super) fn saved_view(
        window: &Window,
        cx: &mut Context<Self>,
    ) -> (Entity<SavedList>, Subscription) {
        let list = cx.new(SavedList::new);
        let events = cx.subscribe_in(
            &list,
            window,
            |shell, list, event: &SavedEvent, window, cx| match event {
                SavedEvent::Open(id) => shell.open_saved(*id, list, window, cx),
                SavedEvent::Question(id) => shell.show_question(*id, window, cx),
                SavedEvent::Listed => shell.dev_saved(list, window, cx),
                SavedEvent::SaveFailed { name, reason } => {
                    shell.not_kept(name, reason, window, cx);
                }
                SavedEvent::OpenFile => Self::choose_sql(window, cx),
                SavedEvent::Forgot(id) => {
                    for tab in shell.tabs.iter_mut().filter(|t| t.listed() == Some(*id)) {
                        tab.kept = None;
                    }
                }
                SavedEvent::Saved {
                    number,
                    id,
                    name,
                    mark,
                } => {
                    let home = kept::Home::List(*id);
                    // The name is a cheap shared string.
                    shell.is_kept(*number, home, *mark, name.clone(), window, cx);
                }
            },
        );
        (list, events)
    }

    /// Shows the tab holding saved SQL `id`, or opens it in a new one.
    pub(super) fn open_saved(
        &mut self,
        id: i64,
        list: &Entity<SavedList>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.tabs.iter().position(|t| t.listed() == Some(id)) {
            self.show_tab(index, window, cx);
            return;
        }
        let Some(saved) = list.read(cx).get(id) else {
            return;
        };
        // Copied out of the list, which the new tab's setup needs `cx` for.
        let (sql, name) = (
            saved.sql.clone(),
            SharedString::from(saved.name.to_string()),
        );
        self.new_tab(&sql, window, cx);
        if let Some(tab) = self.tabs.last_mut() {
            tab.kept = Some(kept::Kept {
                home: kept::Home::List(id),
                mark: kept::mark(&sql),
                changed: false,
            });
            tab.title = Some(name);
        }
        cx.notify();
    }

    /// Reads the open connection's history again.
    pub(super) fn load_history(&self, cx: &mut Context<Self>) {
        let Scope {
            connection,
            database,
        } = self.link.scope();
        self.history
            .update(cx, |list, cx| list.load(connection, database, cx));
    }
}
