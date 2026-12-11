//! Saved SQL: the rail's Saved list, and the box that names what is
//! saved. Saved statements are kept in Sequelizer's own file, per
//! connection and database, and read once when the connection opens.

use std::ops::Range;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, KeyBinding,
    ParentElement, Render, SharedString, Styled, Subscription, Task, Window, actions, div,
    prelude::*, px, rgb, uniform_list,
};
use sequelizer_store::{SavedSql, Scope};

use crate::assets::Icon;
use crate::field::{FieldEvent, TextField};
use crate::local::Local;
use crate::theme::size::{RADIUS_LARGE, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{icon_button, popover_shadow};
use crate::units;

/// One saved statement's height: its name over its first line.
const ROW: f32 = 48.;

actions!(save_sheet, [Close]);

const CONTEXT: &str = "SaveSheet";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Close, Some(CONTEXT))]);
}

/// What the Saved list tells the shell.
pub enum SavedEvent {
    /// Open this saved statement in a tab.
    Open(i64),
    /// Saved: the tab `number` now holds the statement saved as `name`.
    Saved {
        number: u32,
        id: i64,
        name: SharedString,
    },
    /// Saving as `name` failed, for `reason`; the SQL is still in its tab.
    SaveFailed {
        name: SharedString,
        reason: SharedString,
    },
    /// Saved SQL `id` was forgotten: a tab holding it holds plain text now.
    Forgot(i64),
    /// The list was read (or couldn't be).
    Listed,
}

pub struct SavedList {
    appearance: Appearance,
    /// The connection's label and database the list is for.
    scope: Option<(Box<str>, Box<str>)>,
    entries: Vec<SavedSql>,
    loading: Option<Task<()>>,
    saving: Option<Task<()>>,
    /// Sequelizer's own file couldn't be opened: nothing can be saved.
    unavailable: bool,
}

impl EventEmitter<SavedEvent> for SavedList {}

impl SavedList {
    pub const fn new(appearance: Appearance) -> Self {
        Self {
            appearance,
            scope: None,
            entries: Vec::new(),
            loading: None,
            saving: None,
            unavailable: false,
        }
    }

    pub fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        cx.notify();
    }

    /// Saved statements, newest first.
    pub fn entries(&self) -> &[SavedSql] {
        &self.entries
    }

    pub fn get(&self, id: i64) -> Option<&SavedSql> {
        self.entries.iter().find(|s| s.id == id)
    }

    /// Whether something is saved under `name`.
    pub fn has_name(&self, name: &str) -> bool {
        self.entries.iter().any(|s| *s.name == *name)
    }

    /// Reads what is saved for `connection` and `database`, replacing the
    /// list. Off the UI thread: the store is blocking.
    pub fn load(&mut self, connection: &str, database: &str, cx: &mut Context<Self>) {
        // Copied: the store's thread outlives this call, and the list
        // remembers whose it is to save into.
        let scope: (Box<str>, Box<str>) = (connection.into(), database.into());
        let (c, d) = (scope.0.clone(), scope.1.clone());
        self.scope = Some(scope);
        self.entries.clear();
        let asked = cx.global::<Local>().ask(move |store| {
            // Saved SQL that can't be read lists nothing; the rest still works.
            store
                .saved_sql(Scope {
                    connection: &c,
                    database: &d,
                })
                .unwrap_or_default()
        });
        self.loading = Some(cx.spawn(async move |this, cx| {
            let entries = asked.await;
            this.update(cx, |list, cx| {
                list.unavailable = entries.is_none();
                list.entries = entries.unwrap_or_default();
                list.loading = None;
                cx.emit(SavedEvent::Listed);
                cx.notify();
            })
            // The window closed meanwhile.
            .ok();
        }));
        cx.notify();
    }

    /// Saves `sql` as `name` for tab `number`, then reads the list again.
    pub fn save(&mut self, number: u32, name: &str, sql: &str, cx: &mut Context<Self>) {
        let Some((connection, database)) = self.scope.clone() else {
            cx.emit(SavedEvent::SaveFailed {
                name: SharedString::from(name.to_owned()),
                reason: "No connection is open in this window.".into(),
            });
            return;
        };
        // Copied into the job: the store's thread outlives this call.
        let (name_owned, sql): (Box<str>, Box<str>) = (name.into(), sql.into());
        let name = SharedString::from(name.to_owned());
        let asked = cx.global::<Local>().ask(move |store| {
            let scope = Scope {
                connection: &connection,
                database: &database,
            };
            let id = store
                .save_sql(scope, &name_owned, &sql)
                .map_err(|error| SharedString::from(error.to_string()))?;
            Ok((id, store.saved_sql(scope).unwrap_or_default()))
        });
        self.saving = Some(cx.spawn(async move |this, cx| {
            let answer = asked.await.unwrap_or_else(|| {
                Err("Sequelizer couldn’t open its own file on this Mac.".into())
            });
            this.update(cx, |list, cx| {
                list.saving = None;
                match answer {
                    Ok((id, entries)) => {
                        list.entries = entries;
                        cx.emit(SavedEvent::Saved { number, id, name });
                    }
                    Err(reason) => cx.emit(SavedEvent::SaveFailed { name, reason }),
                }
                cx.notify();
            })
            // The window closed meanwhile: nobody to tell.
            .ok();
        }));
    }

    /// Deletes a saved statement.
    /// Asks before forgetting saved SQL `id`: nothing brings it back.
    pub(super) fn ask_forget(&self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(saved) = self.get(id) else {
            return;
        };
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            &format!("Forget \u{201c}{}\u{201d}?", saved.name),
            Some("Its SQL is deleted from this Mac. A tab that has it open keeps the text."),
            &["Forget", "Cancel"],
            cx,
        );
        cx.spawn(async move |list, cx| {
            if answer.await == Ok(0) {
                // The window closed meanwhile: nothing to forget from.
                list.update(cx, |list, cx| list.forget(id, cx)).ok();
            }
        })
        .detach();
    }

    pub(super) fn forget(&mut self, id: i64, cx: &mut Context<Self>) {
        self.entries.retain(|s| s.id != id);
        let asked = cx.global::<Local>().ask(move |store| store.forget_sql(id));
        cx.spawn(async move |_, _| {
            // Already gone from the list; a failure leaves it in the file,
            // and it comes back the next time the list is read.
            asked.await;
        })
        .detach();
        cx.emit(SavedEvent::Forgot(id));
        cx.notify();
    }

    fn rows(&self, range: Range<usize>, view: &Entity<Self>) -> Vec<gpui::AnyElement> {
        let palette = self.appearance.palette();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        self.entries
            .get(range.clone())
            .unwrap_or_default()
            .iter()
            .zip(range)
            .map(|(saved, index)| row(saved, index, now, palette, view))
            .collect()
    }
}

/// One saved statement: its name and when, over its first line.
fn row(
    saved: &SavedSql,
    index: usize,
    now: u64,
    palette: &Palette,
    view: &Entity<SavedList>,
) -> gpui::AnyElement {
    let id = saved.id;
    // Handles on the view, for the clicks; cheap.
    let (open, forget) = (view.clone(), view.clone());
    let group: SharedString = format!("saved-{index}").into();
    div()
        .id(index)
        .debug_selector(move || format!("saved-{index}"))
        .group(group.clone())
        .h(px(ROW))
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .px(px(S3))
        .flex()
        .items_center()
        .gap(px(S2))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(palette.hover_side)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .gap(px(S2))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .semibold()
                                .text_color(rgb(palette.tree_text))
                                .child(saved.name.to_string()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .caption()
                                .text_color(rgb(palette.muted))
                                .child(units::ago(now, saved.saved_at)),
                        ),
                )
                .child(
                    div()
                        .small()
                        .mono()
                        .truncate()
                        .text_color(rgb(palette.muted))
                        .child(first_line(&saved.sql)),
                ),
        )
        .child(
            div()
                .debug_selector(move || format!("forget-saved-{index}"))
                .flex_none()
                .invisible()
                .group_hover(group, Styled::visible)
                .child(
                    icon_button(("forget-saved", index), Icon::Close, palette.muted, palette)
                        .on_click(move |_, window, cx: &mut App| {
                            cx.stop_propagation();
                            forget.update(cx, |list, cx| list.ask_forget(id, window, cx));
                        }),
                ),
        )
        .on_click(move |_, _, cx: &mut App| {
            open.update(cx, |_, cx| cx.emit(SavedEvent::Open(id)));
        })
        .into_any_element()
}

/// A statement's first line that says something, for a row.
pub fn first_line(sql: &str) -> String {
    let line = sql
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    if sql.trim().lines().nth(1).is_some() {
        format!("{line} …")
    } else {
        line.to_owned()
    }
}

impl Render for SavedList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        let base = div()
            .size_full()
            .flex()
            .flex_col()
            .text_color(rgb(palette.tree_text))
            .body()
            .child(
                div()
                    .flex_none()
                    .px(px(S3))
                    .pt(px(S3))
                    .pb(px(S2))
                    .caption()
                    .semibold()
                    .text_color(rgb(palette.muted))
                    .child("SAVED SQL"),
            );
        if self.entries.is_empty() {
            let (title, detail) = match (&self.scope, &self.loading) {
                _ if self.unavailable => (
                    "Saving is off",
                    "Sequelizer couldn’t open its own file on this Mac, so nothing can be saved.",
                ),
                (None, _) => (
                    "No connection",
                    "What you save is kept per connection and database.",
                ),
                (Some(_), Some(_)) => ("Reading…", ""),
                (Some(_), None) => (
                    "Nothing saved yet",
                    "⌘S in a query tab saves its SQL here, on this Mac only. ⌘P finds it by name.",
                ),
            };
            return base.child(
                div()
                    .px(px(S3))
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(div().semibold().child(title))
                    .child(div().small().text_color(rgb(palette.muted)).child(detail)),
            );
        }
        let view = cx.entity();
        base.child(
            uniform_list("saved", self.entries.len(), move |range, _, cx| {
                view.read(cx).rows(range, &view)
            })
            .flex_1(),
        )
    }
}

/// What the naming box tells the shell.
pub enum SheetEvent {
    /// Save tab `number` as this name.
    Save {
        number: u32,
        name: Box<str>,
    },
    Closed,
}

/// The box that asks what to call the SQL being saved.
pub struct SaveSheet {
    appearance: Appearance,
    focus: FocusHandle,
    field: Entity<TextField>,
    /// The tab being saved.
    number: u32,
    /// The name is taken: saving replaces what is saved under it.
    replaces: bool,
    _field_events: Subscription,
}

impl EventEmitter<SheetEvent> for SaveSheet {}

impl Focusable for SaveSheet {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

impl SaveSheet {
    /// For tab `number`, `name` suggested; `taken` says whether a name is
    /// already saved.
    pub fn new(
        number: u32,
        name: &str,
        taken: impl Fn(&str, &App) -> bool + 'static,
        appearance: Appearance,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = cx.new(|cx| {
            TextField::new(name, cx)
                .with_placeholder("Name it")
                .with_appearance(appearance)
        });
        let replaces = taken(name, cx);
        let events = cx.subscribe(&field, move |sheet, field, event: &FieldEvent, cx| {
            let name = field.read(cx).text().trim();
            match event {
                FieldEvent::Changed => {
                    sheet.replaces = taken(name, cx);
                    cx.notify();
                }
                FieldEvent::Submit if !name.is_empty() => cx.emit(SheetEvent::Save {
                    number: sheet.number,
                    name: name.into(),
                }),
                FieldEvent::Submit => {}
            }
        });
        field.read(cx).focus_handle(cx).focus(window, cx);
        Self {
            appearance,
            focus: cx.focus_handle(),
            field,
            number,
            replaces,
            _field_events: events,
        }
    }
}

impl Render for SaveSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        div()
            .id("save-sheet")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(SheetEvent::Closed)))
            .occlude()
            .w(px(420.))
            .flex()
            .flex_col()
            .gap(px(S2))
            .p(px(S4))
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.work))
            .shadow(popover_shadow(palette))
            .text_color(rgb(palette.work_text))
            .body()
            .child(div().semibold().child("Save SQL"))
            .child(self.field.clone())
            .child(
                div()
                    .small()
                    .text_color(rgb(if self.replaces {
                        palette.warning
                    } else {
                        palette.muted
                    }))
                    .child(if self.replaces {
                        "Something is saved under this name: ↵ replaces it."
                    } else {
                        "↵ saves for this connection and database · esc cancels"
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, prelude::*};

    use super::{SaveSheet, SavedEvent, SavedList, SheetEvent, first_line};
    use crate::local::Local;
    use crate::theme::Appearance;

    /// What the list said, as words.
    fn noted(event: &SavedEvent) -> String {
        match event {
            SavedEvent::Open(id) => format!("open {id}"),
            SavedEvent::Forgot(id) => format!("forgot {id}"),
            SavedEvent::SaveFailed { name, reason } => format!("failed {name}: {reason}"),
            SavedEvent::Saved { number, id, name } => format!("saved {number} {id} {name}"),
            SavedEvent::Listed => "listed".to_owned(),
        }
    }

    /// Runs until `done`, letting the store's thread answer.
    fn settle(cx: &mut VisualTestContext, done: impl Fn(&mut VisualTestContext) -> bool) {
        let started = std::time::Instant::now();
        while !done(cx) {
            assert!(started.elapsed().as_secs() < 10, "the store never answered");
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is drawn"));
        cx.simulate_mouse_move(bounds.center(), None, Modifiers::none());
        cx.simulate_click(bounds.center(), Modifiers::none());
        cx.run_until_parked();
    }

    fn names(list: &Entity<SavedList>, cx: &VisualTestContext) -> Vec<String> {
        list.read_with(cx, |list, _| {
            list.entries().iter().map(|s| s.name.to_string()).collect()
        })
    }

    #[gpui::test]
    fn saved_sql_opens_on_a_click_and_is_forgotten_only_once_confirmed(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| cx.set_global(Local::start(None).unwrap()));
        let (list, cx) = cx.add_window_view(|_, _| SavedList::new(Appearance::default()));
        let events = cx.new(|_| Vec::<String>::new());
        cx.update(|_, cx| {
            // The handle the subscription keeps, to note each event.
            let notes = events.clone();
            cx.subscribe(&list, move |_, event: &SavedEvent, cx| {
                notes.update(cx, |notes, _| notes.push(noted(event)));
            })
            .detach();
        });
        list.update(cx, |list, cx| list.load("dev", "shop", cx));
        settle(cx, |cx| list.read_with(cx, |l, _| l.loading.is_none()));

        list.update(cx, |list, cx| list.save(1, "stuck orders", "SELECT 1", cx));
        settle(cx, |cx| names(&list, cx).len() == 1);
        list.update(cx, |list, cx| list.save(2, "orders by day", "SELECT 2", cx));
        settle(cx, |cx| names(&list, cx).len() == 2);
        assert_eq!(names(&list, cx), ["orders by day", "stuck orders"]);
        let ids: Vec<i64> = list.read_with(cx, |l, _| l.entries().iter().map(|s| s.id).collect());

        // A click on the second row opens it.
        click(cx, "saved-1");
        assert_eq!(
            events.read_with(cx, |e, _| e.last().cloned()),
            Some(format!("open {}", ids[1]))
        );

        // × asks first; Cancel keeps it.
        click(cx, "forget-saved-0");
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert_eq!(names(&list, cx).len(), 2);

        // Forget removes it, from the list and the file.
        click(cx, "forget-saved-0");
        cx.simulate_prompt_answer("Forget");
        cx.run_until_parked();
        assert_eq!(names(&list, cx), ["stuck orders"]);
        assert!(events.read_with(cx, |e, _| e.contains(&format!("forgot {}", ids[0]))));
        list.update(cx, |list, cx| list.load("dev", "shop", cx));
        settle(cx, |cx| list.read_with(cx, |l, _| l.loading.is_none()));
        assert_eq!(names(&list, cx), ["stuck orders"]);
    }

    #[gpui::test]
    fn a_save_that_fails_says_why(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        // A file that can't be opened: every save fails.
        cx.update(|cx| cx.set_global(Local::start(Some("/dev/null/nope.db".into())).unwrap()));
        let (list, cx) = cx.add_window_view(|_, _| SavedList::new(Appearance::default()));
        let events = cx.new(|_| Vec::<String>::new());
        cx.update(|_, cx| {
            // The handle the subscription keeps, to note each event.
            let notes = events.clone();
            cx.subscribe(&list, move |_, event: &SavedEvent, cx| {
                notes.update(cx, |notes, _| notes.push(noted(event)));
            })
            .detach();
        });

        // Before any connection: nowhere to save to.
        list.update(cx, |list, cx| list.save(1, "stuck orders", "SELECT 1", cx));
        assert_eq!(
            events.read_with(cx, |e, _| e.clone()),
            ["failed stuck orders: No connection is open in this window."]
        );

        list.update(cx, |list, cx| list.load("dev", "shop", cx));
        settle(cx, |cx| list.read_with(cx, |l, _| l.loading.is_none()));
        assert!(list.read_with(cx, |l, _| l.unavailable));
        list.update(cx, |list, cx| list.save(1, "stuck orders", "SELECT 1", cx));
        settle(cx, |cx| list.read_with(cx, |l, _| l.saving.is_none()));
        assert_eq!(
            events.read_with(cx, |e, _| e.last().cloned()),
            Some(
                "failed stuck orders: Sequelizer couldn’t open its own file on this Mac."
                    .to_owned()
            )
        );
        assert_eq!(names(&list, cx).len(), 0);
    }

    #[gpui::test]
    fn the_naming_box_saves_what_is_typed_and_warns_before_replacing(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::field::bind_keys(cx);
            super::bind_keys(cx);
        });
        let (sheet, cx) = cx.add_window_view(|window, cx| {
            SaveSheet::new(
                7,
                "Query 7",
                |name, _| name == "stuck orders",
                Appearance::default(),
                window,
                cx,
            )
        });
        let events = cx.new(|_| Vec::<String>::new());
        cx.update(|_, cx| {
            // The handle the subscription keeps, to note each event.
            let notes = events.clone();
            cx.subscribe(&sheet, move |_, event: &SheetEvent, cx| {
                let note = match event {
                    SheetEvent::Save { number, name } => format!("save {number} {name}"),
                    SheetEvent::Closed => "closed".to_owned(),
                };
                notes.update(cx, |notes, _| notes.push(note));
            })
            .detach();
        });
        cx.run_until_parked();
        assert!(!sheet.read_with(cx, |s, _| s.replaces));

        // An empty name saves nothing.
        cx.simulate_keystrokes("cmd-backspace enter");
        assert_eq!(events.read_with(cx, |e, _| e.len()), 0);

        cx.simulate_input("stuck orders");
        assert!(sheet.read_with(cx, |s, _| s.replaces));
        cx.simulate_keystrokes("enter");
        cx.simulate_keystrokes("escape");
        assert_eq!(
            events.read_with(cx, |e, _| e.clone()),
            ["save 7 stuck orders", "closed"]
        );
    }

    #[test]
    fn a_row_shows_the_first_line_that_says_something() {
        assert_eq!(first_line("\n  SELECT 1\n"), "SELECT 1");
        assert_eq!(first_line("-- stuck\nSELECT *\nFROM t"), "-- stuck …");
        assert_eq!(first_line(""), "");
    }
}
