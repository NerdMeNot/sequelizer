//! Exporting a table's rows to a file: every row the filters let through,
//! read by key a part at a time and written whole (no value is cut), in
//! the format picked. Columns marked personal, in Meaning or by a comment
//! containing `[pii]`, ask for a reason first, which goes to the audit log
//! with the export. A failed or stopped export leaves what was there
//! before.

use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, Context, Entity, FocusHandle, Focusable as _, IntoElement, KeyDownEvent,
    ParentElement, Styled, Subscription, Task, Window, div, prelude::*, px, rgb, rgba,
};
use sequelizer_context::facts::Facts;
use sequelizer_engine::ColumnDetail;
use sequelizer_engine::export::Format;

use super::{TableEvent, TableView};
use crate::assets::Icon;
use crate::db::{Connection, Export};
use crate::field::{FieldEvent, TextField};
use crate::shell::export_rows::{Written, form_card};
use crate::theme::Palette;
use crate::theme::size::{PAGE, RADIUS_LARGE, S2, S4, S6, TIGHT};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, popover_shadow};
use crate::units;

const CARD: f32 = 520.;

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
const CHOICES: [Choice; 5] = [
    Choice::new(Export::Text(Format::Csv), "CSV", "csv", "Opens anywhere"),
    Choice::new(
        Export::Text(Format::Tsv),
        "TSV",
        "tsv",
        "Tabs between values",
    ),
    Choice::new(
        Export::Text(Format::JsonLines),
        "JSON lines",
        "jsonl",
        "One object a row",
    ),
    Choice::new(
        Export::Text(Format::Markdown),
        "Markdown",
        "md",
        "A table for a document",
    ),
    Choice::new(Export::Insert, "SQL", "sql", "An INSERT a row"),
];

/// A format, its name, its file's extension and a word on it.
struct Choice {
    how: Export,
    name: &'static str,
    extension: &'static str,
    word: &'static str,
}

impl Choice {
    const fn new(
        how: Export,
        name: &'static str,
        extension: &'static str,
        word: &'static str,
    ) -> Self {
        Self {
            how,
            name,
            extension,
            word,
        }
    }
}

fn choice(how: Export) -> (&'static str, &'static str) {
    CHOICES
        .iter()
        .find(|choice| choice.how == how)
        .map_or(("CSV", "csv"), |choice| (choice.name, choice.extension))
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

/// The columns marked personal, by a comment or in what is known of the
/// table, whatever name they were marked under.
fn personal<'a>(columns: &'a [ColumnDetail], facts: Option<&Facts>) -> Vec<&'a str> {
    let told = |name: &str| {
        facts.is_some_and(|facts| {
            let marked = facts.columns.iter().filter(|said| said.personal);
            marked
                .flat_map(|said| std::iter::once(&said.name).chain(&said.also))
                .any(|marked| **marked == *name)
        })
    };
    columns
        .iter()
        .filter(|c| marked_personal(c.comment.as_deref()) || told(&c.name))
        .map(|c| &*c.name)
        .collect()
}

/// The folder the save panel opens in: Downloads, else home.
pub(in crate::shell) fn downloads() -> PathBuf {
    let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from);
    let downloads = home.join("Downloads");
    if downloads.is_dir() { downloads } else { home }
}

/// `~/…` for a path under the home folder.
pub(in crate::shell) fn shown(path: &Path) -> String {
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
        let facts = self
            .meaning
            .as_ref()
            .and_then(|(known, _)| known.read(cx).facts(cx));
        let personal: Vec<Box<str>> = personal(&table.details().columns, facts)
            .into_iter()
            .filter(|name| {
                let shown = shown.as_ref();
                shown.is_none_or(|names| names.iter().any(|shown| **shown == **name))
            })
            // The dialog's own copies of the names it lists.
            .map(Into::into)
            .collect();
        let reason = (!personal.is_empty()).then(|| {
            cx.new(|cx| {
                TextField::new("", cx).with_placeholder("Why: a support ticket, an audit request…")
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
        let how = dialog.how;
        let Some((table, columns)) = self.grid.read(cx).export_source(how) else {
            self.export_failed("The rows aren't a table's read by key.".into(), cx);
            return;
        };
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
                .background_spawn(async move { Written::new(target) })
                .await;
            let mut file = match created {
                Ok(file) => Some(file),
                Err(error) => return failed(format!("The file couldn't be made: {error}"), cx),
            };
            // The part being written while the next is read: at most two
            // parts are held, whatever the table's size.
            let mut writing: Option<(Task<std::io::Result<Written>>, u32)> = None;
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
                if let Some(open) = file.take() {
                    writing = Some((
                        cx.background_spawn(async move { open.with(text.as_bytes()) }),
                        part_rows,
                    ));
                }
                match part.next {
                    Some(next) => after = Some(next),
                    None => break,
                }
            }
            if let Some((written, part_rows)) = writing.take() {
                let finished = cx
                    .background_spawn(async move { written.await?.finish(None) })
                    .await;
                if let Err(error) = finished {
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

    /// Stop: the task is dropped, so no further part is read, and the
    /// unfinished file goes with it.
    fn stop_export(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.export.as_mut() else {
            return;
        };
        if matches!(dialog.step, Step::Writing { .. }) {
            dialog.step = Step::Failed("Stopped. No file was left.".into());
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
        let title = estimate.map_or_else(
            || format!("Export {}", self.name),
            |n| format!("Export about {}", units::count(n, "row", "rows")),
        );
        let which = if filters.is_empty() {
            format!("Every row of {}, every value whole", self.name)
        } else {
            let filters: Vec<String> = filters
                .iter()
                .map(sequelizer_engine::filter::Filter::describe)
                .collect();
            format!("Those that match: {}", filters.join(", "))
        };
        let card = div()
            .id("export")
            .track_focus(&dialog.focus)
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    view.close_export(window, cx);
                }
            }))
            .w(px(CARD))
            .max_w_full()
            .p(px(PAGE))
            .flex()
            .flex_col()
            .gap(px(S4))
            .rounded(px(RADIUS_LARGE))
            .bg(rgb(palette.work))
            .border_1()
            .border_color(rgb(palette.border))
            .shadow(popover_shadow(palette))
            .text_color(rgb(palette.work_text))
            .body()
            .child(
                div()
                    .child(div().title().child(title))
                    .child(div().small().text_color(rgb(palette.muted)).child(which)),
            )
            .child(Self::forms(dialog, palette, cx))
            .children(Self::personal_view(dialog, palette))
            .child(Self::export_state(dialog, palette))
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

    fn forms(dialog: &ExportDialog, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let busy = matches!(
            dialog.step,
            Step::Asking { .. } | Step::Chosen(_) | Step::Writing { .. }
        );
        let card = |choice: &'static Choice| {
            let (how, extension) = (choice.how, choice.extension);
            form_card((choice.name, choice.word), dialog.how == how, palette)
                .debug_selector(move || format!("export-{extension}"))
                .when(!busy, |d| {
                    d.on_click(cx.listener(move |view, _, _, cx| {
                        if let Some(dialog) = view.export.as_mut() {
                            dialog.how = how;
                            // What was written is another file's story.
                            if matches!(dialog.step, Step::Done { .. } | Step::Failed(_)) {
                                dialog.step = Step::Choosing;
                            }
                            cx.notify();
                        }
                    }))
                })
        };
        let (first, rest) = CHOICES.split_at(3);
        div()
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(div().flex().gap(px(S2)).children(first.iter().map(card)))
            .child(div().flex().gap(px(S2)).children(rest.iter().map(card)))
    }

    /// Why personal columns are leaving, asked only where there are some.
    fn personal_view(dialog: &ExportDialog, palette: &Palette) -> Option<impl IntoElement> {
        // Entity handles are cheap references.
        let reason = dialog.reason.clone()?;
        let (are, they) = if dialog.personal.len() == 1 {
            ("is", "it is")
        } else {
            ("are", "they are")
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(TIGHT))
                .child(div().small().medium().child(format!(
                    "{} {are} personal. Why {they} leaving?",
                    dialog.personal.join(", ")
                )))
                .child(
                    div()
                        .debug_selector(|| "export-reason".to_owned())
                        .child(reason),
                )
                .child(
                    div()
                        .small()
                        .text_color(rgb(palette.muted))
                        .child("Kept in the audit log with the export."),
                ),
        )
    }

    /// How it goes, or went. Its line is always there, so nothing moves.
    fn export_state(dialog: &ExportDialog, palette: &Palette) -> impl IntoElement {
        let (words, ink) = match &dialog.step {
            Step::Choosing | Step::Asking { .. } | Step::Chosen(_) => {
                (String::new(), palette.muted)
            }
            Step::Writing { rows, .. } => (
                format!("Writing… {}", units::count(*rows, "row", "rows")),
                palette.muted,
            ),
            Step::Done { path, rows } => (
                format!("{} in {}.", units::count(*rows, "row", "rows"), shown(path)),
                palette.ok,
            ),
            Step::Failed(message) => (message.to_string(), palette.danger),
        };
        div()
            .debug_selector(|| "export-state".to_owned())
            .min_h(px(S4))
            .small()
            .tabular()
            .text_color(rgb(ink))
            .child(words)
    }

    fn export_buttons(
        dialog: &ExportDialog,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let writing = matches!(dialog.step, Step::Writing { .. });
        let done = match &dialog.step {
            Step::Done { path, .. } => Some(path.clone()),
            _ => None,
        };
        let close = Button::new(
            "export-close",
            if done.is_some() { "Done" } else { "Cancel" },
        )
        .kind(Kind::Quiet)
        .render(palette)
        .debug_selector(|| "export-close".to_owned())
        .on_click(cx.listener(|view, _, window, cx| view.close_export(window, cx)));
        let main = if writing {
            Button::new("export-stop", "Stop")
                .kind(Kind::Secondary)
                .icon(Icon::Stop)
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
            Button::new("export-go", "Save…")
                .kind(Kind::Primary)
                .icon(Icon::Download)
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
    use sequelizer_context::facts::{ColumnFacts, Facts};
    use sequelizer_engine::ColumnDetail;

    /// A column marked in Meaning asks for a reason as one marked by its
    /// comment does, whatever name it was marked under.
    #[test]
    fn personal_columns_are_those_marked_either_way() {
        let column = |name: &str, comment: Option<&str>| ColumnDetail {
            name: name.into(),
            comment: comment.map(Into::into),
            ..crate::shell::table::ui_tests::column(name, "text")
        };
        let columns = [
            column("id", None),
            column("phone", Some("[pii]")),
            column("mail", None),
            column("street", None),
        ];
        assert_eq!(super::personal(&columns, None), ["phone"]);
        let facts = Facts {
            columns: vec![
                ColumnFacts {
                    personal: true,
                    also: vec!["mail".into()],
                    ..ColumnFacts::named("email")
                },
                ColumnFacts {
                    personal: true,
                    ..ColumnFacts::named("street")
                },
                ColumnFacts::named("id"),
            ],
            ..Facts::default()
        };
        assert_eq!(
            super::personal(&columns, Some(&facts)),
            ["phone", "mail", "street"]
        );
    }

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
