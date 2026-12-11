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
    /// `SEQUELIZER_DEV_SAVE=<name>`: save the active tab as `name` once the
    /// list is read (`?` opens the naming box), for screenshots.
    DevSave(Box<str>),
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
                if let Ok(name) = std::env::var("SEQUELIZER_DEV_SAVE") {
                    cx.emit(SavedEvent::DevSave(name.into()));
                }
                cx.notify();
            })
            // The window closed meanwhile.
            .ok();
        }));
        cx.notify();
    }

    /// Saves `sql` as `name` for tab `number`, then reads the list again.
    pub fn save(&mut self, number: u32, name: &str, sql: &str, cx: &Context<Self>) {
        let Some((connection, database)) = self.scope.clone() else {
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
            let id = store.save_sql(scope, &name_owned, &sql).ok()?;
            Some((id, store.saved_sql(scope).unwrap_or_default()))
        });
        self.saving = Some(cx.spawn(async move |this, cx| {
            let Some(Some((id, entries))) = asked.await else {
                return;
            };
            this.update(cx, |list, cx| {
                list.entries = entries;
                list.saving = None;
                cx.emit(SavedEvent::Saved { number, id, name });
                cx.notify();
            })
            .ok();
        }));
    }

    /// Deletes a saved statement.
    fn forget(&mut self, id: i64, cx: &mut Context<Self>) {
        self.entries.retain(|s| s.id != id);
        let asked = cx.global::<Local>().ask(move |store| store.forget_sql(id));
        cx.spawn(async move |_, _| {
            // Already gone from the list; a failure leaves it in the file,
            // and it comes back the next time the list is read.
            asked.await;
        })
        .detach();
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
                .flex_none()
                .invisible()
                .group_hover(group, Styled::visible)
                .child(
                    icon_button(("forget-saved", index), Icon::Close, palette.muted, palette)
                        .on_click(move |_, _, cx: &mut App| {
                            cx.stop_propagation();
                            forget.update(cx, |list, cx| list.forget(id, cx));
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
                    "Sequelizer couldn't open its own file on this Mac, so nothing can be saved.",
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
        field.read(cx).focus_handle(cx).focus(window);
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
    use super::first_line;

    #[test]
    fn a_row_shows_the_first_line_that_says_something() {
        assert_eq!(first_line("\n  SELECT 1\n"), "SELECT 1");
        assert_eq!(first_line("-- stuck\nSELECT *\nFROM t"), "-- stuck …");
        assert_eq!(first_line(""), "");
    }
}
