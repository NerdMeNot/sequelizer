//! Where a saved connection's window was left: its tabs, kept in
//! Sequelizer's own file as they change and brought back the next time it
//! opens. A query's text comes back unrun; an object is read again only
//! once its tab is looked at. Results, comparisons and conversations'
//! tabs aren't kept (a conversation is in Chats).

use std::path::PathBuf;
use std::time::Duration;

use gpui::{Context, SharedString, Task, Window};
use sequelizer_engine::ObjectKind;
use sequelizer_store::{KeptQuery, KeptTab, LeftOff};

use super::kept::{Home, Kept, mark};
use super::{QueryTab, Shell, Shown};
use crate::local::Local;

/// How long after a change the tabs are written: once for a burst of
/// typing. Closing the window or quitting writes them at once.
const SETTLE: Duration = Duration::from_secs(2);

/// Keeping this window's tabs.
#[derive(Default)]
pub(super) enum Keeping {
    /// Not a saved connection's, or what was kept couldn't be read:
    /// nothing is written, so nothing kept is lost.
    #[default]
    Off,
    /// The store is being asked where it was left.
    Asking,
    On {
        /// The write waiting for changes to settle.
        writing: Option<Task<()>>,
    },
    /// Its last tab was closed: the next window starts on the page.
    Emptied,
}

/// An object whose tab came back and hasn't been looked at yet.
pub(super) struct Waiting {
    pub(super) schema: Box<str>,
    pub(super) name: Box<str>,
    pub(super) kind: ObjectKind,
}

impl Shell {
    /// Asks the store where this connection's window was left, and brings
    /// its tabs back.
    pub(super) fn ask_left_off(&mut self, window: &Window, cx: &Context<Self>) {
        let Some(id) = self.saved.as_ref().map(|saved| saved.id) else {
            return;
        };
        self.keeping = Keeping::Asking;
        let asking = cx.global::<Local>().ask(move |store| store.left_off(id));
        cx.spawn_in(window, async move |shell, cx| {
            let read = asking.await;
            shell
                .update_in(cx, |shell, window, cx| {
                    let Some(Ok(left)) = read else {
                        shell.keeping = Keeping::Off;
                        return;
                    };
                    shell.keeping = Keeping::On { writing: None };
                    shell.take_up(left, window, cx);
                })
                // The window closed first: what was kept stays.
                .ok();
        })
        .detach();
    }

    /// Puts back the tabs `left` holds, before any opened meanwhile, which
    /// stay in front (SQL carried here, a table asked for elsewhere).
    fn take_up(&mut self, left: LeftOff, window: &mut Window, cx: &mut Context<Self>) {
        if left.tabs.is_empty() {
            return;
        }
        self.drop_carried_twice(&left, cx);
        let opened = self.tabs.len();
        let page = self.tabs.iter().position(QueryTab::is_page);
        let mut in_front = (opened > usize::from(page.is_some()))
            .then(|| self.active_tab().map(|tab| tab.number))
            .flatten();
        let mut order = Vec::with_capacity(left.tabs.len());
        for (position, kept) in left.tabs.into_iter().enumerate() {
            let number = match kept {
                KeptTab::Page => page.and_then(|i| self.tabs.get(i)).map(|tab| tab.number),
                // One tab an object, also where two were kept, or it was
                // opened before these came.
                KeptTab::Object { schema, name, kind }
                    if let Some(index) = self.object_tab((&schema, &name, kind), cx) =>
                {
                    self.tabs.get(index).map(|tab| tab.number)
                }
                KeptTab::Object { schema, name, kind } => {
                    self.new_tab("", window, cx);
                    self.tabs.last_mut().map(|tab| {
                        // The tab's own copy of the name, for its title.
                        tab.title = Some(SharedString::from(name.to_string()));
                        tab.waiting = Some(Waiting { schema, name, kind });
                        tab.number
                    })
                }
                KeptTab::Query(query) => self.bring_back(query, window, cx),
            };
            let Some(number) = number else {
                continue;
            };
            if position == left.active && in_front.is_none() {
                in_front = Some(number);
            }
            if !order.contains(&number) {
                order.push(number);
            }
        }
        // The page goes unless it was open when the window was left.
        self.tabs
            .retain(|tab| !tab.is_page() || order.contains(&tab.number));
        self.tabs.sort_by_key(|tab| {
            order
                .iter()
                .position(|number| *number == tab.number)
                .unwrap_or(usize::MAX)
        });
        let active = in_front
            .and_then(|number| self.tab_index(number))
            .unwrap_or_default();
        self.show_tab(active, window, cx);
        self.focus_guard(window, cx);
        self.read_files_again(cx);
    }

    /// SQL carried here that a tab left here already holds, as when the
    /// person goes to the next environment and back: that tab is enough.
    /// Not where the carried one waits for a name to be typed.
    fn drop_carried_twice(&mut self, left: &LeftOff, cx: &gpui::App) {
        let holds = |sql: &str| {
            left.tabs
                .iter()
                .any(|kept| matches!(kept, KeptTab::Query(query) if query.sql.trim() == sql))
        };
        let twice = |tab: &QueryTab| {
            tab.arrived
                .as_ref()
                .is_some_and(|arrived| arrived.waits_for_name().is_none())
                && holds(tab.editor.read(cx).text().trim())
        };
        self.tabs.retain(|tab| !twice(tab));
        self.active = self.active.min(self.tabs.len().saturating_sub(1));
    }

    /// A query's tab as it was, unrun.
    pub(super) fn bring_back(
        &mut self,
        query: KeptQuery,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<u32> {
        // Still "Query 3", unless a tab here is called that already.
        let nth = Some(query.number).filter(|nth| *nth > 0 && !self.is_nth_taken(*nth));
        match query.carried {
            Some(from) => self.carry_in(&query.sql, from, window, cx),
            None => self.new_tab(&query.sql, window, cx),
        }
        let tab = self.tabs.last_mut()?;
        tab.nth = nth.unwrap_or(tab.nth);
        tab.title = query
            .title
            .map(|title| SharedString::from(title.to_string()));
        tab.reads = query
            .reads
            .map(|reads| SharedString::from(reads.to_string()));
        let home = query
            .file
            .map(|file| Home::File(PathBuf::from(&*file)))
            .or_else(|| query.saved.map(Home::List));
        let now = mark(&query.sql);
        tab.kept = home.map(|home| Kept {
            home,
            mark: query.mark.unwrap_or(now),
            changed: query.mark.is_some_and(|mark| mark != now),
        });
        tab.editor
            .update(cx, |editor, cx| editor.go_to(query.cursor, cx));
        Some(tab.number)
    }

    /// The tabs changed: written once they settle.
    pub(super) fn note_tabs(&mut self, cx: &Context<Self>) {
        if matches!(self.keeping, Keeping::Off | Keeping::Asking) {
            return;
        }
        if matches!(self.keeping, Keeping::On { writing: Some(_) }) {
            return;
        }
        let writing = cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(SETTLE).await;
            shell
                .update(cx, |shell, cx| {
                    shell.keep_tabs(cx);
                    if let Keeping::On { writing } = &mut shell.keeping {
                        *writing = None;
                    }
                })
                // The window closed: it wrote them itself.
                .ok();
        });
        self.keeping = Keeping::On {
            writing: Some(writing),
        };
    }

    /// Writes the tabs now: they settled, the window is closing, or the
    /// app is quitting.
    pub fn keep_tabs(&self, cx: &gpui::App) {
        let Some(id) = self.saved.as_ref().map(|saved| saved.id) else {
            return;
        };
        let left = match self.keeping {
            Keeping::Off | Keeping::Asking => return,
            Keeping::Emptied => LeftOff::default(),
            Keeping::On { .. } => self.left_off(cx),
        };
        cx.global::<Local>().send(move |store| {
            // Not written, the window opens as it was a moment before.
            let done = store.keep_tabs(id, &left);
            store.noted(done);
        });
    }

    /// Writes the tabs as the window closes, and nothing after: a read
    /// still in flight can hold this view past the next window's opening,
    /// which must find what was written here and not be written over.
    pub fn keep_last(&mut self, cx: &gpui::App) {
        if self.was_emptied() && matches!(self.keeping, Keeping::On { .. }) {
            self.keeping = Keeping::Emptied;
        }
        self.keep_tabs(cx);
        self.keeping = Keeping::Off;
    }

    fn left_off(&self, cx: &gpui::App) -> LeftOff {
        // Objects of another database on the server aren't this one's.
        let home = self.link.connection().is_none_or(|connection| {
            self.saved
                .as_ref()
                .is_some_and(|saved| *saved.database == *connection.database())
        });
        let mut left = LeftOff::default();
        for (index, tab) in self.tabs.iter().enumerate() {
            let Some(kept) = tab.kept(home, cx) else {
                continue;
            };
            if index <= self.active {
                left.active = left.tabs.len();
            }
            left.tabs.push(kept);
        }
        left
    }

    /// Whether the tab in front came back and is still to be read, now
    /// that it can be.
    pub(super) fn has_waiting(&self) -> bool {
        self.link.connection().is_some()
            && self.active_tab().is_some_and(|tab| tab.waiting.is_some())
    }

    /// Reads the object the tab in front waits for.
    pub(super) fn open_waiting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.has_waiting() {
            return;
        }
        let index = self.active;
        let Some(waiting) = self.tabs.get_mut(index).and_then(|tab| tab.waiting.take()) else {
            return;
        };
        self.fill_object(
            index,
            &waiting.schema,
            &waiting.name,
            waiting.kind,
            window,
            cx,
        );
        self.show_tab(index, window, cx);
    }
}

impl QueryTab {
    fn is_page(&self) -> bool {
        self.object
            .as_ref()
            .is_some_and(super::ObjectTab::is_arrived)
    }

    /// The object it shows, or waits to: schema, name and kind.
    pub(super) fn shows_object<'a>(
        &'a self,
        cx: &'a gpui::App,
    ) -> Option<(&'a str, &'a str, ObjectKind)> {
        if let Some(waiting) = &self.waiting {
            return Some((&waiting.schema, &waiting.name, waiting.kind));
        }
        match &self.object.as_ref()?.view {
            Shown::Table(view) => {
                let (schema, name) = view.read(cx).names();
                Some((schema, name, ObjectKind::Table))
            }
            Shown::Other(view) => {
                let view = view.read(cx);
                let (schema, name) = view.names();
                Some((schema, name, view.kind()))
            }
            _ => None,
        }
    }

    /// The tab as it is kept; `None` for one that isn't.
    pub(super) fn kept(&self, home: bool, cx: &gpui::App) -> Option<KeptTab> {
        // The store's own copies, for its thread.
        if let Some(waiting) = &self.waiting {
            return Some(KeptTab::Object {
                schema: waiting.schema.clone(),
                name: waiting.name.clone(),
                kind: waiting.kind,
            });
        }
        let object = |(schema, name): (&str, &str), kind| KeptTab::Object {
            schema: schema.into(),
            name: name.into(),
            kind,
        };
        match self.object.as_ref().map(|object| &object.view) {
            None => {
                let editor = self.editor.read(cx);
                Some(KeptTab::Query(KeptQuery {
                    sql: editor.text().into(),
                    cursor: editor.cursor_offset(),
                    number: self.nth,
                    title: self.title.as_ref().map(|title| (**title).into()),
                    reads: self.reads.as_ref().map(|reads| (**reads).into()),
                    saved: self.listed(),
                    file: self.file().and_then(|file| file.to_str()).map(Into::into),
                    mark: self.kept.as_ref().map(|kept| kept.mark),
                    carried: self
                        .arrived
                        .as_ref()
                        .and_then(|arrived| arrived.waits_for_name())
                        .map(Into::into),
                }))
            }
            Some(Shown::Arrived(_)) => Some(KeptTab::Page),
            Some(Shown::Table(view)) if home => {
                Some(object(view.read(cx).names(), ObjectKind::Table))
            }
            Some(Shown::Other(view)) if home => {
                let view = view.read(cx);
                Some(object(view.names(), view.kind()))
            }
            Some(_) => None,
        }
    }
}
