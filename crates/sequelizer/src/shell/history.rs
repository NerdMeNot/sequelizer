//! The results panel's History tab: what ran on this connection and
//! database, newest first, read from Sequelizer's own file.

use std::ops::Range;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    App, Context, Entity, EventEmitter, IntoElement, ParentElement, Render, SharedString, Styled,
    Task, Window, div, prelude::*, px, rgb, uniform_list,
};
use sequelizer_store::{Actor, HistoryEntry, Scope};

use crate::local::Local;
use crate::theme::size::{S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::units;

/// Entries shown: history is for finding a recent statement again; older
/// ones are a search away.
const LIMIT: u32 = 200;
/// One entry's height: a line of code with room around it.
const ROW: f32 = 32.;

/// What the tab tells the shell.
pub enum HistoryEvent {
    /// Open this statement in a new tab.
    Open(Box<str>),
}

pub struct History {
    appearance: Appearance,
    entries: Vec<HistoryEntry>,
    /// Every statement history holds for this scope, not only those shown.
    total: Option<u64>,
    loading: Option<Task<()>>,
}

impl EventEmitter<HistoryEvent> for History {}

impl History {
    pub const fn new(appearance: Appearance) -> Self {
        Self {
            appearance,
            entries: Vec::new(),
            total: None,
            loading: None,
        }
    }

    pub fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        cx.notify();
    }

    /// Reads history for this connection and database again.
    pub fn load(&mut self, connection: &str, database: &str, cx: &Context<Self>) {
        // Copied into the job: the store's thread outlives this call.
        let (connection, database): (Box<str>, Box<str>) = (connection.into(), database.into());
        let asked = cx.global::<Local>().ask(move |store| {
            let scope = Scope {
                connection: &connection,
                database: &database,
            };
            // A history that can't be read shows as empty, not as an error:
            // it is a convenience, and running statements doesn't need it.
            (
                store.history(scope, None, LIMIT).unwrap_or_default(),
                store.history_count(scope).ok(),
            )
        });
        self.loading = Some(cx.spawn(async move |this, cx| {
            let Some((entries, total)) = asked.await else {
                return;
            };
            this.update(cx, |history, cx| {
                history.entries = entries;
                history.total = total;
                history.loading = None;
                cx.notify();
            })
            // The tab closed meanwhile.
            .ok();
        }));
    }

    /// What the panel's header says: where the list comes from and how long
    /// it is.
    pub fn summary(&self, connection: &str) -> Option<String> {
        let total = self.total?;
        Some(format!(
            "from Sequelizer's history · {} on {connection}",
            units::count(total, "statement", "statements")
        ))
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
            .map(|(entry, index)| row(entry, index, now, palette, view))
            .collect()
    }
}

/// One statement: when, what, who, how long, and how it ended.
fn row(
    entry: &HistoryEntry,
    index: usize,
    now: u64,
    palette: &Palette,
    view: &Entity<History>,
) -> gpui::AnyElement {
    let first_line = entry
        .sql
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    let more = entry.sql.trim().lines().nth(1).is_some();
    // Shown text is owned by the element.
    let shown = SharedString::from(if more {
        format!("{} …", first_line.trim_end())
    } else {
        first_line.trim_end().to_owned()
    });
    let when = u64::try_from(entry.ran_at).map_or_else(|_| String::new(), |at| ago(now, at));
    let took = units::duration(std::time::Duration::from_millis(u64::from(
        entry.duration_ms,
    )));
    let (status, color) = match (&entry.error, entry.rows) {
        (Some(_), _) => ("failed".to_owned(), palette.danger),
        (None, Some(rows)) => (units::count(rows, "row", "rows"), palette.ok),
        (None, None) => ("ok".to_owned(), palette.ok),
    };
    // A handle on the view, for the click; cheap.
    let view = view.clone();
    div()
        .id(index)
        .h(px(ROW))
        .flex()
        .items_center()
        .gap(px(S3))
        .px(px(S4))
        .border_b_1()
        .border_color(rgb(palette.line))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(palette.hover)))
        .child(
            div()
                .w(px(88.))
                .flex_none()
                .small()
                .tabular()
                .text_color(rgb(palette.muted))
                .child(when),
        )
        .child(div().flex_1().min_w_0().truncate().mono().child(shown))
        .child(
            div()
                .w(px(72.))
                .flex_none()
                .small()
                .text_color(rgb(palette.muted))
                .child(match entry.actor {
                    Actor::Person => "",
                    Actor::Ai => "assistant",
                }),
        )
        .child(
            div()
                .w(px(72.))
                .flex_none()
                .flex()
                .justify_end()
                .mono()
                .tabular()
                .child(took),
        )
        .child(
            div()
                .w(px(96.))
                .flex_none()
                .small()
                .tabular()
                .text_color(rgb(color))
                .child(status),
        )
        .on_click(move |_, _, cx: &mut App| {
            view.update(cx, |history, cx| {
                if let Some(entry) = history.entries.get(index) {
                    cx.emit(HistoryEvent::Open(entry.sql.clone()));
                }
            });
        })
        .into_any_element()
}

/// How long ago `at` was, the way people say it.
fn ago(now: u64, at: u64) -> String {
    let seconds = now.saturating_sub(at);
    match seconds {
        0..60 => "just now".to_owned(),
        60..3_600 => format!("{} min ago", seconds / 60),
        3_600..86_400 => format!("{} h ago", seconds / 3_600),
        86_400..172_800 => "yesterday".to_owned(),
        _ => format!("{} days ago", seconds / 86_400),
    }
}

impl Render for History {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        let base = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.work))
            .text_color(rgb(palette.work_text))
            .body();
        if self.entries.is_empty() {
            return base.child(
                div()
                    .p(px(S4))
                    .flex()
                    .flex_col()
                    .gap(px(S2))
                    .child(div().semibold().child(if self.loading.is_some() {
                        "Reading history…"
                    } else {
                        "Nothing has run on this connection yet"
                    }))
                    .child(
                        div()
                            .small()
                            .text_color(rgb(palette.muted))
                            .child("Every statement you run is kept here, on this Mac only."),
                    ),
            );
        }
        let view = cx.entity();
        base.child(
            uniform_list("history", self.entries.len(), move |range, _, cx| {
                view.read(cx).rows(range, &view)
            })
            .flex_1(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::ago;

    #[test]
    fn times_read_as_people_say_them() {
        let now = 1_000_000;
        assert_eq!(ago(now, now - 5), "just now");
        assert_eq!(ago(now, now - 4 * 60), "4 min ago");
        assert_eq!(ago(now, now - 2 * 3_600), "2 h ago");
        assert_eq!(ago(now, now - 30 * 3_600), "yesterday");
        assert_eq!(ago(now, now - 3 * 86_400), "3 days ago");
        // A clock that moved back reads as now, not as the future.
        assert_eq!(ago(now, now + 50), "just now");
    }
}
