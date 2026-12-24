//! Exporting a table's rows to a file: every row the filters let through,
//! read by key a part at a time and written whole (no value is cut), in
//! the format picked. Columns marked personal (a comment containing
//! `[pii]`) ask for a reason first, which goes to the audit log with the
//! export.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, Context, Entity, FocusHandle, Focusable as _, IntoElement, KeyDownEvent,
    ParentElement, Styled, Subscription, Task, Window, div, prelude::*, px, rgb, rgba,
};
use sequelizer_engine::export::Format;

use super::{TableEvent, TableView};
use crate::db::{Connection, Export};
use crate::field::{FieldEvent, TextField};
use crate::theme::Palette;
use crate::theme::size::{RADIUS, RADIUS_LARGE, S1, S2, S3, S6};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, popover_shadow};
use crate::units;

/// Rows asked for in the first part: few, until their size is known.
const FIRST_PART_ROWS: u32 = 50;

/// The most rows in a part.
const MOST_PART_ROWS: u32 = 10_000;

/// What a part should come to: after the first, rows are asked for to
/// make about this much text, whatever a row's size.
const PART_BYTES: usize = 4 * 1024 * 1024;

/// Rows to ask for after a part of `rows` rows that came to `bytes`,
/// having asked for `asked`: about [`PART_BYTES`] worth, growing at most
/// four times a part (so a run of small rows before large ones costs
/// little), never more than [`MOST_PART_ROWS`] nor fewer than one.
fn next_count(asked: u32, rows: u32, bytes: usize) -> u32 {
    let Some(per_row) = usize::try_from(rows)
        .ok()
        .filter(|r| *r > 0)
        .map(|r| (bytes / r).max(1))
    else {
        return asked;
    };
    let fits = u32::try_from(PART_BYTES / per_row).unwrap_or(u32::MAX);
    fits.clamp(1, asked.saturating_mul(4).clamp(1, MOST_PART_ROWS))
}

/// The formats offered, in the order shown.
const CHOICES: [(Export, &str, &str); 5] = [
    (Export::Text(Format::Csv), "CSV", "csv"),
    (Export::Text(Format::Tsv), "TSV", "tsv"),
    (Export::Text(Format::JsonLines), "JSON lines", "jsonl"),
    (Export::Text(Format::Markdown), "Markdown", "md"),
    (Export::Insert, "SQL INSERTs", "sql"),
];

fn choice(how: Export) -> (&'static str, &'static str) {
    CHOICES
        .iter()
        .find(|(c, ..)| *c == how)
        .map_or(("CSV", "csv"), |(_, name, extension)| (*name, *extension))
}

/// The dialog's state.
pub(in crate::shell) struct ExportDialog {
    how: Export,
    /// Columns marked personal, by name.
    personal: Vec<Box<str>>,
    /// Where the reason for exporting them is typed.
    reason: Option<Entity<TextField>>,
    focus: FocusHandle,
    pub(super) step: Step,
    _typed: Option<Subscription>,
}

pub(super) enum Step {
    Choosing,
    /// The save panel is open.
    Asking {
        _task: Task<()>,
    },
    /// Where to write is known: the shell is asked to start.
    Chosen(PathBuf),
    Writing {
        path: PathBuf,
        rows: u64,
        _task: Task<()>,
    },
    Done {
        path: PathBuf,
        rows: u64,
    },
    Failed(Box<str>),
}

/// Whether a column's comment marks it personal.
fn marked_personal(comment: Option<&str>) -> bool {
    comment.is_some_and(|c| c.to_ascii_lowercase().contains("[pii]"))
}

/// The folder the save panel opens in: Downloads, else home.
pub(in crate::shell) fn downloads() -> PathBuf {
    let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from);
    let downloads = home.join("Downloads");
    if downloads.is_dir() { downloads } else { home }
}

/// `~/…` for a path under the home folder.
fn shown(path: &Path) -> String {
    std::env::var_os("HOME")
        .and_then(|home| path.strip_prefix(home).ok())
        .map_or_else(
            || path.display().to_string(),
            |rest| format!("~/{}", rest.display()),
        )
}

impl TableView {
    /// The Export button: the dialog, CSV picked.
    pub(in crate::shell) fn open_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(table) = self.table() else {
            return;
        };
        let shown: Option<Vec<Box<str>>> = self
            .grid
            .read(cx)
            .columns()
            .map(|columns| columns.iter().map(|c| c.name.clone()).collect());
        let personal: Vec<Box<str>> = table
            .details()
            .columns
            .iter()
            .filter(|c| marked_personal(c.comment.as_deref()))
            .filter(|c| shown.as_ref().is_none_or(|names| names.contains(&c.name)))
            // The dialog's own copies of the names it lists.
            .map(|c| c.name.clone())
            .collect();
        let appearance = self.appearance;
        let reason = (!personal.is_empty()).then(|| {
            cx.new(|cx| {
                TextField::new("", cx)
                    .with_placeholder("Why: a support ticket, an audit request…")
                    .with_appearance(appearance)
            })
        });
        let typed = reason.as_ref().map(|field| {
            cx.subscribe_in(field, window, |view, _, event, window, cx| match event {
                FieldEvent::Submit => view.choose_file(window, cx),
                FieldEvent::Changed => cx.notify(),
            })
        });
        let focus = cx.focus_handle();
        match &reason {
            Some(field) => field.read(cx).focus_handle(cx).focus(window, cx),
            None => focus.focus(window, cx),
        }
        self.export = Some(ExportDialog {
            how: Export::Text(Format::Csv),
            personal,
            reason,
            focus,
            step: Step::Choosing,
            _typed: typed,
        });
        cx.notify();
    }

    fn close_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.export = None;
        self.grid.read(cx).focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// The reason typed, when personal columns ask for one.
    fn export_reason(dialog: &ExportDialog, cx: &gpui::App) -> Option<String> {
        dialog
            .reason
            .as_ref()
            .map(|field| field.read(cx).text().trim().to_owned())
    }

    fn may_export(dialog: &ExportDialog, cx: &gpui::App) -> bool {
        matches!(
            dialog.step,
            Step::Choosing | Step::Failed(_) | Step::Done { .. }
        ) && Self::export_reason(dialog, cx).is_none_or(|reason| !reason.is_empty())
    }

    /// Export pressed: where to write it, from the save panel.
    fn choose_file(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.export.as_ref() else {
            return;
        };
        if !Self::may_export(dialog, cx) {
            return;
        }
        let (_, extension) = choice(dialog.how);
        let suggested = format!("{}.{extension}", self.name);
        let asked = cx.prompt_for_new_path(&downloads(), Some(&suggested));
        let task = cx.spawn_in(window, async move |view, cx| {
            let path = match asked.await {
                Ok(Ok(Some(path))) => Some(path),
                Ok(Ok(None)) | Err(_) => None,
                Ok(Err(error)) => {
                    view.update(cx, |view, cx| {
                        view.export_failed(format!("The save panel failed: {error}").into(), cx);
                    })
                    .ok();
                    return;
                }
            };
            view.update(cx, |view, cx| view.file_chosen(path, cx)).ok();
        });
        if let Some(dialog) = self.export.as_mut() {
            dialog.step = Step::Asking { _task: task };
        }
        cx.notify();
    }

    /// The save panel answered: the shell, which holds the connection,
    /// is asked to start (or nothing, if it was cancelled).
    pub(in crate::shell) fn file_chosen(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        let Some(dialog) = self.export.as_mut() else {
            return;
        };
        match path {
            Some(path) => {
                dialog.step = Step::Chosen(path);
                cx.emit(TableEvent::Export);
            }
            None => dialog.step = Step::Choosing,
        }
        cx.notify();
    }

    fn export_failed(&mut self, message: Box<str>, cx: &mut Context<Self>) {
        if let Some(dialog) = self.export.as_mut() {
            dialog.step = Step::Failed(message);
        }
        cx.notify();
    }

    /// Reads the rows from `connection` and writes them to the file
    /// chosen, a part at a time.
    pub(in crate::shell) fn start_export(
        &mut self,
        connection: &Connection,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self.export.as_ref() else {
            return;
        };
        let Step::Chosen(path) = &dialog.step else {
            return;
        };
        let Some((table, columns)) = self.grid.read(cx).export_source() else {
            self.export_failed("The rows aren't a table's read by key.".into(), cx);
            return;
        };
        let how = dialog.how;
        // The task's own handle and path: it outlives this call.
        let connection = connection.clone();
        let path = path.clone();
        let target = path.clone();
        let task = cx.spawn_in(window, async move |view, cx| {
            let failed = |message: String, cx: &mut gpui::AsyncWindowContext| {
                view.update(cx, |view, cx| view.export_failed(message.into(), cx))
                    .ok();
            };
            let created = cx
                .background_spawn(async move { std::fs::File::create(&target) })
                .await;
            let mut file = match created {
                Ok(file) => Some(file),
                Err(error) => return failed(format!("The file couldn't be made: {error}"), cx),
            };
            // The part being written while the next is read: at most two
            // parts are held, whatever the table's size.
            let mut writing: Option<(Task<std::io::Result<std::fs::File>>, u32)> = None;
            let (mut after, mut count, mut rows) = (None, FIRST_PART_ROWS, 0_u64);
            loop {
                let read = connection
                    .export_part(&table, after.take(), count, &columns, how)
                    .await;
                if let Some((written, part_rows)) = writing.take() {
                    match written.await {
                        Ok(done) => file = Some(done),
                        Err(error) => {
                            return failed(
                                format!("Writing the file failed after {rows} rows: {error}"),
                                cx,
                            );
                        }
                    }
                    rows += u64::from(part_rows);
                    view.update(cx, |view, cx| view.export_progress(rows, cx))
                        .ok();
                }
                let part = match read {
                    Ok(part) => part,
                    Err(error) => return failed(error.to_string(), cx),
                };
                count = next_count(count, part.rows, part.text.len());
                let (text, part_rows) = (part.text, part.rows);
                if let Some(mut open) = file.take() {
                    writing = Some((
                        cx.background_spawn(async move {
                            open.write_all(text.as_bytes()).map(|()| open)
                        }),
                        part_rows,
                    ));
                }
                match part.next {
                    Some(next) => after = Some(next),
                    None => break,
                }
            }
            if let Some((written, part_rows)) = writing.take() {
                if let Err(error) = written.await {
                    return failed(
                        format!("Writing the file failed after {rows} rows: {error}"),
                        cx,
                    );
                }
                rows += u64::from(part_rows);
            }
            view.update(cx, |view, cx| view.exported(rows, cx)).ok();
        });
        if let Some(dialog) = self.export.as_mut() {
            dialog.step = Step::Writing {
                path,
                rows: 0,
                _task: task,
            };
        }
        cx.notify();
    }

    fn export_progress(&mut self, written: u64, cx: &mut Context<Self>) {
        if let Some(ExportDialog {
            step: Step::Writing { rows, .. },
            ..
        }) = self.export.as_mut()
        {
            *rows = written;
            cx.notify();
        }
    }

    /// Every row written: said, and for personal columns, audited.
    fn exported(&mut self, rows: u64, cx: &mut Context<Self>) {
        let Some(dialog) = self.export.as_mut() else {
            return;
        };
        let Step::Writing { path, .. } = &dialog.step else {
            return;
        };
        let path = path.clone();
        if !dialog.personal.is_empty() {
            let (name, _) = choice(dialog.how);
            let reason = Self::export_reason(dialog, cx).unwrap_or_default();
            cx.emit(TableEvent::Audit {
                what: format!(
                    "export of {}.{} ({}) as {name} to {}",
                    self.schema,
                    self.name,
                    dialog.personal.join(", "),
                    shown(&path)
                ),
                outcome: format!(
                    "ok, {}; reason: {reason}",
                    units::count(rows, "row", "rows")
                ),
            });
        }
        if let Some(dialog) = self.export.as_mut() {
            dialog.step = Step::Done { path, rows };
        }
        cx.notify();
    }

    /// Stop: the task is dropped, so no further part is read. What was
    /// written stays in the file, and the dialog says how much.
    fn stop_export(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.export.as_mut() else {
            return;
        };
        if let Step::Writing { path, rows, .. } = &dialog.step {
            dialog.step = Step::Failed(
                format!(
                    "Stopped: {} has the first {}.",
                    shown(path),
                    units::count(*rows, "row", "rows")
                )
                .into(),
            );
        }
        cx.notify();
    }

    /// The dialog over the table, while exporting.
    pub(super) fn export_view(
        &self,
        dialog: &ExportDialog,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let bar = self.filters.read(cx);
        let filters = bar.filters();
        let estimate = bar
            .estimate()
            .or_else(|| self.table().and_then(|t| t.details().about.rows));
        let about =
            estimate.map_or_else(String::new, |n| format!(" · about {}", units::grouped(n)));
        let (scope, under) = if filters.is_empty() {
            (
                format!("Every row of {}{about}", self.name),
                "no filters".to_owned(),
            )
        } else {
            (
                format!("All rows that match the filters{about}"),
                filters
                    .iter()
                    .map(sequelizer_engine::filter::Filter::describe)
                    .collect::<Vec<_>>()
                    .join(", "),
            )
        };
        let card = div()
            .id("export")
            .track_focus(&dialog.focus)
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    view.close_export(window, cx);
                }
            }))
            .w(px(560.))
            .max_w_full()
            .flex()
            .flex_col()
            .gap(px(S3))
            .p(px(S6))
            .rounded(px(RADIUS_LARGE))
            .bg(rgb(palette.work))
            .border_1()
            .border_color(rgb(palette.border))
            .shadow(popover_shadow(palette))
            .child(
                div()
                    .title()
                    .semibold()
                    .child(format!("Export rows from {}", self.name)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .p(px(S3))
                    .rounded(px(RADIUS))
                    .border_1()
                    .border_color(rgb(palette.accent))
                    .bg(rgb(palette.chip))
                    .child(div().semibold().child(scope))
                    .child(
                        div()
                            .caption()
                            .text_color(rgb(palette.muted))
                            .child(format!(
                                "{under}; read by key about {} at a time and written as it comes, every value whole",
                                units::bytes(u64::try_from(PART_BYTES).unwrap_or(u64::MAX))
                            )),
                    ),
            )
            .child(div().semibold().child("Format"))
            .child(Self::format_chips(dialog, palette, cx))
            .child(Self::personal_view(dialog, palette))
            .children(Self::export_state(dialog, palette))
            .child(Self::export_buttons(dialog, palette, cx));
        div()
            .id("export-scrim")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p(px(S6))
            .bg(rgba(palette.shadow))
            .occlude()
            .child(card)
            .into_any_element()
    }

    fn format_chips(
        dialog: &ExportDialog,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let busy = matches!(
            dialog.step,
            Step::Asking { .. } | Step::Chosen(_) | Step::Writing { .. }
        );
        div()
            .flex()
            .flex_wrap()
            .gap(px(S2))
            .children(CHOICES.iter().map(|&(how, name, extension)| {
                let picked = dialog.how == how;
                let id = format!("export-{extension}");
                div()
                    .id(gpui::SharedString::from(id.clone()))
                    .debug_selector(move || id)
                    .px(px(S2))
                    .py(px(S1))
                    .rounded(px(RADIUS))
                    .border_1()
                    .border_color(rgb(if picked {
                        palette.accent
                    } else {
                        palette.border
                    }))
                    .when(picked, |d| d.bg(rgb(palette.chip)))
                    .when(!busy, |d| {
                        d.cursor_pointer()
                            .hover(|s| s.bg(rgb(palette.hover)))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if let Some(dialog) = view.export.as_mut() {
                                    dialog.how = how;
                                    cx.notify();
                                }
                            }))
                    })
                    .child(name)
            }))
    }

    fn personal_view(dialog: &ExportDialog, palette: &Palette) -> impl IntoElement {
        let words = if dialog.personal.is_empty() {
            "No column here is marked personal. A column is marked by a comment containing [pii]; exporting one asks for a reason, kept in the audit log.".to_owned()
        } else {
            format!(
                "{} marked personal. Say why they are leaving the database: the reason is kept in the audit log with the export.",
                dialog.personal.join(", ")
            )
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S1))
            .child(div().semibold().child("Personal data"))
            .child(div().caption().text_color(rgb(palette.muted)).child(words))
            .children(dialog.reason.as_ref().map(|field| {
                div()
                    .debug_selector(|| "export-reason".to_owned())
                    // Entity handles are cheap references.
                    .child(field.clone())
            }))
    }

    /// Progress, the result, or why it failed.
    fn export_state(dialog: &ExportDialog, palette: &Palette) -> Option<AnyElement> {
        let (words, color) = match &dialog.step {
            Step::Choosing | Step::Asking { .. } | Step::Chosen(_) => return None,
            Step::Writing { path, rows, .. } => (
                format!(
                    "Writing to {}… {} so far",
                    shown(path),
                    units::count(*rows, "row", "rows")
                ),
                palette.work_text,
            ),
            Step::Done { path, rows } => (
                format!(
                    "Wrote {} to {}.",
                    units::count(*rows, "row", "rows"),
                    shown(path)
                ),
                palette.ok,
            ),
            Step::Failed(message) => (message.to_string(), palette.danger),
        };
        Some(
            div()
                .body()
                .tabular()
                .text_color(rgb(color))
                .child(words)
                .into_any_element(),
        )
    }

    fn export_buttons(
        dialog: &ExportDialog,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let (name, _) = choice(dialog.how);
        let writing = matches!(dialog.step, Step::Writing { .. });
        let done = match &dialog.step {
            Step::Done { path, .. } => Some(path.clone()),
            _ => None,
        };
        let close = Button::new(
            "export-close",
            if done.is_some() { "Close" } else { "Cancel" },
        )
        .kind(Kind::Secondary)
        .keys("esc")
        .render(palette)
        .debug_selector(|| "export-close".to_owned())
        .on_click(cx.listener(|view, _, window, cx| view.close_export(window, cx)));
        let main = if writing {
            Button::new("export-stop", "Stop")
                .kind(Kind::Secondary)
                .render(palette)
                .debug_selector(|| "export-stop".to_owned())
                .on_click(cx.listener(|view, _, _, cx| view.stop_export(cx)))
        } else if let Some(path) = done {
            Button::new("export-reveal", "Show in Finder")
                .kind(Kind::Primary)
                .render(palette)
                .debug_selector(|| "export-reveal".to_owned())
                .on_click(cx.listener(move |_, _, _, cx| cx.reveal_path(&path)))
        } else {
            Button::new("export-go", format!("Export as {name}…"))
                .kind(Kind::Primary)
                .disabled(!Self::may_export(dialog, cx))
                .render(palette)
                .debug_selector(|| "export-go".to_owned())
                .on_click(cx.listener(|view, _, window, cx| view.choose_file(window, cx)))
        };
        div()
            .flex()
            .justify_end()
            .gap(px(S2))
            .when(!writing, |d| d.child(close))
            .child(main)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_comment_marks_a_column_personal() {
        assert!(super::marked_personal(Some("Customer email [PII]")));
        assert!(super::marked_personal(Some("[pii] phone")));
        assert!(!super::marked_personal(Some("pii")));
        assert!(!super::marked_personal(None));
    }
}

#[cfg(test)]
mod part_tests {
    use super::{FIRST_PART_ROWS, MOST_PART_ROWS, PART_BYTES, next_count};

    #[test]
    fn parts_come_to_about_the_same_size_whatever_a_rows_size() {
        // Small rows: the count grows four times a part, up to the most.
        assert_eq!(next_count(FIRST_PART_ROWS, 50, 50 * 40), 200);
        assert_eq!(next_count(8000, 8000, 8000 * 40), MOST_PART_ROWS);
        // Rows of a megabyte: four to a part.
        assert_eq!(next_count(FIRST_PART_ROWS, 50, 50 * 1024 * 1024), 4);
        // A row larger than a part: one at a time.
        assert_eq!(next_count(4, 4, 4 * 2 * PART_BYTES), 1);
        // Nothing came back: ask as before.
        assert_eq!(next_count(200, 0, 0), 200);
    }
}
