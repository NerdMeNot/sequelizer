//! Importing a CSV (or other delimited) file, into a table from its page or
//! into a new one: which file column goes into which table column, a guess at each column's type,
//! then a check of every record on the server (rolled back) that says
//! line by line what wouldn't go in, then the import itself. The rows
//! that wouldn't go in can be saved to a file to fix.
//!
//! The file is never held here: it is read a piece at a time, off the UI
//! thread, to learn its columns, again by the connection as it sends the
//! records, and again to save the rejected. Each reading says how far it
//! has got and stops when the dialog stops listening.
//!
//! The page it was opened on holds the dialog and draws it over itself; the
//! shell, which has the connection, runs what it asks for.

use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, Context, Entity, EventEmitter, FocusHandle, IntoElement, KeyDownEvent,
    ParentElement, Render, SharedString, Styled, Task, Window, anchored, deferred, div, prelude::*,
    px, rgb, rgba,
};
use sequelizer_engine::Dialect;
use sequelizer_engine::import::{FileColumn, Guess, Kind, Matched, Surveyed, match_column};

use crate::db::{
    Connection, ImportPlan, Imported, Progress, Report, may_hold, type_for, words_for,
};
use crate::delimited::ImportFile;
use crate::field::TextField;
use crate::theme;
use crate::theme::Palette;
use crate::theme::size::{HAIR, ICON_SMALL, RADIUS, RADIUS_LARGE, S1, S2, S3, S4, S6};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind as ButtonKind, menu_panel, menu_row, popover_shadow, segmented};
use crate::units;

/// One file column and where it goes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Mapping {
    name: Box<str>,
    /// Its first two different values.
    sample: Box<str>,
    guess: Guess,
    /// For a new table, the kind of column to make (the guess, or what
    /// the person picked).
    kind: Kind,
    /// The table column it goes into, by place; `None` is skipped.
    target: Option<usize>,
    matched: Option<Matched>,
}

/// Where the rows go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Destination {
    Existing,
    New,
}

/// A menu open on a mapping's row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pick {
    Target(usize),
    Kind(usize),
}

enum Step {
    /// The file being read to learn its columns: bytes read, of its size.
    Reading {
        read: u64,
        size: u64,
        _task: Task<()>,
    },
    Mapping,
    Checking {
        progress: Progress,
        _task: Task<()>,
    },
    Checked(Report),
    Importing {
        progress: Progress,
        _task: Task<()>,
    },
    Imported(Report),
    Failed(Box<str>),
}

/// The table the dialog was opened on: its rows may go into it.
pub(super) struct Existing {
    pub name: Box<str>,
    /// The columns this login may fill, each with its type.
    pub columns: Vec<(Box<str>, Box<str>)>,
    /// Its key's columns; empty where it has none.
    pub key: Vec<Box<str>>,
}

/// Where the dialog may put rows.
pub(super) struct ImportInto {
    /// Whose types the columns are written in.
    pub dialect: Dialect,
    pub schema: Box<str>,
    /// `None` where there is no table yet: only a new one can be made.
    pub table: Option<Existing>,
    /// On production, the connection's name: typed to import.
    pub confirm: Option<SharedString>,
}

/// What the dialog asks of the page that holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ImportEvent {
    /// Check or import, on the window's connection.
    Run,
    /// Done with it.
    Closed(Brought),
}

/// What an import left behind, once its dialog closes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Brought {
    Nothing,
    /// Rows, into the table it was opened on.
    Rows,
    /// A table it made.
    Table {
        schema: Box<str>,
        name: Box<str>,
    },
}

/// The dialog.
pub(super) struct Import {
    place: ImportInto,
    /// The file's name, and where it is.
    file: Box<str>,
    path: PathBuf,
    bytes: u64,
    /// Records to import (after the header).
    records: u64,
    delimiter: char,
    header: bool,
    mappings: Vec<Mapping>,
    into: Destination,
    /// The new table's name.
    new_name: Entity<TextField>,
    /// On production: the connection's name, typed to import.
    confirm: Option<Entity<TextField>>,
    picking: Option<Pick>,
    focus: FocusHandle,
    step: Step,
    /// The file being read again, its first line said to be something else.
    again: Option<Task<()>>,
    /// Asked of the shell: import (`true`) or only check.
    commit: bool,
    saving: Option<Task<()>>,
}

/// The file's columns matched to `columns` (each a name), with their
/// guessed types.
fn mappings(file: &[FileColumn], columns: &[&str]) -> Vec<Mapping> {
    let mut taken = Vec::new();
    file.iter()
        .map(|column| {
            let found = match_column(&column.name, columns, &taken);
            if let Some((at, _)) = found {
                taken.push(at);
            }
            Mapping {
                // The dialog's own copies: the survey is dropped.
                name: column.name.clone(),
                sample: column.sample.clone(),
                guess: column.guess,
                kind: column.guess.kind,
                target: found.map(|(at, _)| at),
                matched: found.map(|(_, how)| how),
            }
        })
        .collect()
}

/// A column name made from a file's: lower case, `_` for anything but
/// letters and digits.
fn column_name(name: &str) -> String {
    let made: String = name
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    if made.is_empty() {
        "column".to_owned()
    } else {
        made
    }
}

/// The new table's columns: each file column's name, a repeated one with a
/// number, since a table can't have two alike.
fn new_columns(mappings: &[Mapping]) -> Vec<String> {
    mappings
        .iter()
        .fold(Vec::with_capacity(mappings.len()), |mut made, mapping| {
            let name = column_name(&mapping.name);
            let free = |name: &String| !made.contains(name);
            let name = if free(&name) {
                name
            } else {
                (2..=mappings.len() + 1)
                    .map(|n| format!("{name}_{n}"))
                    .find(free)
                    .unwrap_or(name)
            };
            made.push(name);
            made
        })
}

/// What the Check column says of a mapping, and whether it is a warning.
fn check_words(
    dialect: Dialect,
    mapping: &Mapping,
    target: Option<(&str, &str)>,
) -> (String, bool) {
    let Some((name, type_name)) = target else {
        return ("not imported".to_owned(), false);
    };
    if mapping.guess.other_dates > 0 {
        return (
            format!(
                "{} in another date format",
                units::count(
                    u64::try_from(mapping.guess.other_dates).unwrap_or(u64::MAX),
                    "value",
                    "values"
                )
            ),
            true,
        );
    }
    if !may_hold(dialect, type_name, mapping.guess.kind) {
        return (
            format!("{name} is {type_name}: some values may not fit"),
            true,
        );
    }
    match mapping.matched {
        Some(Matched::Same) => ("matches".to_owned(), false),
        _ => ("renamed".to_owned(), false),
    }
}

/// "a guess", by the type a new table would use.
const KINDS: [Kind; 7] = [
    Kind::Text,
    Kind::Integer,
    Kind::BigInteger,
    Kind::Decimal,
    Kind::Boolean,
    Kind::Date,
    Kind::Timestamp,
];

/// Asks for the file to import; `chosen` has the one picked.
pub(super) fn choose_file<V: 'static>(
    window: &Window,
    cx: &Context<V>,
    chosen: impl FnOnce(&mut V, PathBuf, &mut Window, &mut Context<V>) + 'static,
) {
    let asked = cx.prompt_for_paths(gpui::PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some("Import".into()),
    });
    cx.spawn_in(window, async move |view, cx| {
        if let Ok(Ok(Some(paths))) = asked.await
            && let Some(path) = paths.into_iter().next()
        {
            // The page went away meanwhile: nothing to import into.
            view.update_in(cx, |view, window, cx| chosen(view, path, window, cx))
                .ok();
        }
    })
    .detach();
}

impl EventEmitter<ImportEvent> for Import {}

impl Import {
    /// The dialog on `path`, read off the UI thread to learn its columns,
    /// saying how far it has got. Closing the dialog stops the reading.
    pub(super) fn new(
        path: PathBuf,
        place: ImportInto,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let task = Self::survey(&path, None, cx);
        let name = path.file_name().map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        let suggested = column_name(name.rsplit_once('.').map_or(&*name, |(stem, _)| stem));
        let new_name = cx.new(|cx| TextField::new(&suggested, cx).mono());
        let confirm = place
            .confirm
            .as_ref()
            .map(|name| cx.new(|cx| TextField::new("", cx).mono().with_placeholder(name.clone())));
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self {
            file: name.into(),
            path,
            bytes: 0,
            records: 0,
            delimiter: ',',
            header: false,
            mappings: Vec::new(),
            into: if place.table.is_some() {
                Destination::Existing
            } else {
                Destination::New
            },
            place,
            new_name,
            confirm,
            picking: None,
            focus,
            step: Step::Reading {
                read: 0,
                size: 0,
                _task: task,
            },
            again: None,
            commit: false,
            saving: None,
        }
    }

    /// Reads the file to learn its columns; dropped, the reading stops.
    fn survey(path: &Path, header: Option<bool>, cx: &Context<Self>) -> Task<()> {
        let (tell, mut heard) = tokio::sync::watch::channel((0, 0));
        let (answer, answered) = tokio::sync::oneshot::channel();
        // The reader's own copy of the path: it outlives this call.
        let reading = path.to_path_buf();
        cx.background_spawn(async move {
            let surveyed = crate::delimited::survey(&reading, header, &tell);
            // The dialog closed meanwhile.
            answer.send(surveyed).ok();
        })
        // It stops by itself once nobody hears it: see `survey`.
        .detach();
        cx.spawn(async move |view, cx| {
            while heard.changed().await.is_ok() {
                let (read, size) = *heard.borrow_and_update();
                let shown = view.update(cx, |view, cx| {
                    if let Step::Reading {
                        read: r, size: s, ..
                    } = &mut view.step
                    {
                        (*r, *s) = (read, size);
                        cx.notify();
                    }
                });
                if shown.is_err() {
                    return;
                }
            }
            let surveyed = answered
                .await
                .unwrap_or_else(|_| Err("the file couldn't be read".to_owned()));
            view.update(cx, |view, cx| view.surveyed(surveyed, cx)).ok();
        })
    }

    /// The first line names the columns, or is a row, a person says: the
    /// file is read again as that, with the columns there until it is.
    fn first_line_is(&mut self, names: bool, cx: &mut Context<Self>) {
        if self.header == names || !matches!(self.step, Step::Mapping | Step::Failed(_)) {
            return;
        }
        self.header = names;
        self.picking = None;
        self.again = Some(Self::survey(&self.path, Some(names), cx));
        cx.notify();
    }

    /// The file read: its columns matched to the table's, or why it
    /// can't be imported.
    fn surveyed(
        &mut self,
        surveyed: Result<Option<(char, Surveyed)>, String>,
        cx: &mut Context<Self>,
    ) {
        self.again = None;
        match surveyed {
            Ok(Some((delimiter, file))) => {
                let names: Vec<&str> = self.columns().iter().map(|(name, _)| &**name).collect();
                self.mappings = mappings(&file.columns, &names);
                self.records = file.records;
                self.delimiter = delimiter;
                self.header = file.header;
                if let Step::Reading { size, .. } = self.step {
                    self.bytes = size;
                }
                self.step = Step::Mapping;
            }
            // Nobody was listening: the dialog has moved on.
            Ok(None) => {}
            Err(why) => {
                self.step = Step::Failed(format!("{} can't be imported: {why}.", self.file).into());
            }
        }
        // SEQUELIZER_DEV_DATA_OPEN=import!:<path> presses Check too, for
        // screenshots. For development, never in normal use.
        if matches!(self.step, Step::Mapping)
            && crate::switches::var("SEQUELIZER_DEV_DATA_OPEN")
                .is_ok_and(|v| v.starts_with("import!:"))
        {
            self.press(false, cx);
        }
        cx.notify();
    }

    /// The columns of the table it was opened on, each with its type.
    fn columns(&self) -> &[(Box<str>, Box<str>)] {
        self.place
            .table
            .as_ref()
            .map_or(&[], |table| table.columns.as_slice())
    }

    /// The table the rows go into, as it is called now.
    fn table_name(&self, cx: &gpui::App) -> Box<str> {
        match (&self.place.table, self.into) {
            // The words' and the plan's own copy.
            (Some(table), Destination::Existing) => table.name.clone(),
            _ => self.new_name.read(cx).text().trim().into(),
        }
    }

    fn close(&self, cx: &mut Context<Self>) {
        let brought = match (&self.step, self.into) {
            (Step::Imported(_), Destination::Existing) => Brought::Rows,
            (Step::Imported(_), Destination::New) => Brought::Table {
                // The event's own copy.
                schema: self.place.schema.clone(),
                name: self.table_name(cx),
            },
            _ => Brought::Nothing,
        };
        cx.emit(ImportEvent::Closed(brought));
    }

    /// The plan the dialog makes: each mapped file column, into the table
    /// or a new one.
    fn plan(&self, cx: &gpui::App) -> Option<ImportPlan> {
        // The plan's own copies of the names: it travels to the
        // connection's task.
        let (columns, key): (Vec<_>, Vec<Box<str>>) = match (&self.place.table, self.into) {
            (Some(table), Destination::Existing) => (
                self.mappings
                    .iter()
                    .enumerate()
                    .filter_map(|(i, m)| {
                        let (name, type_name) = table.columns.get(m.target?)?;
                        Some((i, name.clone(), type_name.clone()))
                    })
                    .collect(),
                table.key.clone(),
            ),
            _ => (
                self.mappings
                    .iter()
                    .zip(new_columns(&self.mappings))
                    .enumerate()
                    .map(|(i, (m, name))| {
                        (i, name.into(), type_for(self.place.dialect, m.kind).into())
                    })
                    .collect(),
                Vec::new(),
            ),
        };
        let table = self.table_name(cx);
        if columns.is_empty() || table.is_empty() {
            return None;
        }
        Some(ImportPlan {
            schema: self.place.schema.clone(),
            table,
            columns,
            create: self.into == Destination::New,
            key,
        })
    }

    /// On production, whether the connection's name has been typed.
    fn is_named(&self, cx: &gpui::App) -> bool {
        match (&self.confirm, &self.place.confirm) {
            (Some(field), Some(name)) => field.read(cx).text() == name.as_ref(),
            _ => true,
        }
    }

    /// Check or Import pressed: the shell, which holds the connection,
    /// runs it.
    fn press(&mut self, commit: bool, cx: &mut Context<Self>) {
        if (!commit || self.is_named(cx))
            && self.again.is_none()
            && !matches!(self.step, Step::Checking { .. } | Step::Importing { .. })
        {
            self.commit = commit;
            self.picking = None;
            cx.emit(ImportEvent::Run);
        }
    }

    /// Runs the check or the import on `connection`.
    pub(super) fn run(&mut self, connection: &Connection, cx: &mut Context<Self>) {
        let Some(plan) = self.plan(cx) else {
            self.step =
                Step::Failed("Nothing to import: no file column goes into the table.".into());
            cx.notify();
            return;
        };
        let commit = self.commit;
        let file = ImportFile {
            // The connection's reader opens the file again.
            path: self.path.clone(),
            delimiter: self.delimiter,
            header: self.header,
        };
        let (mut heard, running) = connection.import(plan, file, commit);
        // Sent to the connection now, not when first awaited: progress
        // comes only once it runs. Dropped with the dialog's task, which
        // stops the import.
        let running = cx.background_spawn(running);
        let task = cx.spawn(async move |view, cx| {
            // Ends when the import does: the connection lets go of its end.
            while heard.changed().await.is_ok() {
                let step = *heard.borrow_and_update();
                let shown = view.update(cx, |view, cx| {
                    if let Step::Checking { progress, .. } | Step::Importing { progress, .. } =
                        &mut view.step
                    {
                        *progress = step;
                        cx.notify();
                    }
                });
                if shown.is_err() {
                    return;
                }
            }
            let imported = running.await;
            view.update(cx, |view, cx| view.done(imported, cx)).ok();
        });
        let progress = Progress::Starting;
        self.step = if commit {
            Step::Importing {
                progress,
                _task: task,
            }
        } else {
            Step::Checking {
                progress,
                _task: task,
            }
        };
        cx.notify();
    }

    /// Stop pressed while checking or importing: back to the columns.
    /// Dropping the task stops the import, rolled back.
    fn stop(&mut self, cx: &mut Context<Self>) {
        self.step = Step::Mapping;
        cx.notify();
    }

    fn done(&mut self, imported: Result<Imported, crate::db::Error>, cx: &mut Context<Self>) {
        self.step = match imported {
            Ok(Imported::Done(report)) if self.commit => Step::Imported(report),
            Ok(Imported::Done(report)) => Step::Checked(report),
            Ok(Imported::Stopped) => Step::Mapping,
            Ok(Imported::Unreadable(why)) => Step::Failed(
                format!("Nothing was imported: the file couldn't be read to its end ({why}).")
                    .into(),
            ),
            Ok(Imported::InTransaction) => Step::Failed(
                "A query tab began a transaction that hasn't ended. Commit or roll it back there first: importing here would commit it too. Nothing was imported.".into(),
            ),
            // Its last word was to come: it may have gone in whole.
            Err(error) if self.commit && error.lost() => Step::Failed(
                "The connection was lost before the server said how it ended: the rows may be in, or not. Look at the table before you import them again.".into(),
            ),
            Err(error) => Step::Failed(format!("Nothing was imported: {error}").into()),
        };
        cx.notify();
    }

    /// Save rejected.csv: the records that wouldn't go in, as they were
    /// in the file, under its column names. The file is read again, off
    /// the UI thread, as it is written.
    fn save_rejected(&mut self, window: &Window, cx: &Context<Self>) {
        let (Step::Checked(report) | Step::Imported(report)) = &self.step else {
            return;
        };
        // The writer's own copies: it runs after the dialog may be gone.
        let rejected = Report {
            runs: report.runs.clone(),
            ..Report::default()
        };
        let names: Vec<Box<str>> = self.mappings.iter().map(|m| m.name.clone()).collect();
        let file = ImportFile {
            path: self.path.clone(),
            delimiter: self.delimiter,
            header: self.header,
        };
        let stem = self
            .file
            .rsplit_once('.')
            .map_or(&*self.file, |(stem, _)| stem);
        let asked = cx.prompt_for_new_path(
            &super::table::downloads(),
            Some(&format!("{stem}-rejected.csv")),
        );
        let task = cx.spawn_in(window, async move |_, cx| {
            if let Ok(Ok(Some(path))) = asked.await {
                // A failure leaves the rows in the dialog to save again.
                cx.background_spawn(async move {
                    let names: Vec<&str> = names.iter().map(|n| &**n).collect();
                    crate::delimited::write_rejected(&file, |l| rejected.rejects(l), &names, &path)
                })
                .await
                .ok();
            }
        });
        self.saving = Some(task);
    }
}

// ---- The dialog's view ----

impl Render for Import {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let records = self.records;
        let (title, body): (String, AnyElement) = match &self.step {
            Step::Checked(report) => (
                if report.failed == 0 {
                    "Every row would go in".to_owned()
                } else {
                    format!(
                        "{} of {} wouldn't go in",
                        units::grouped(report.failed),
                        units::count(records, "row", "rows")
                    )
                },
                self.report_view(report, false, palette, cx)
                    .into_any_element(),
            ),
            Step::Imported(report) => (
                format!(
                    "Imported {} into {}",
                    units::count(report.inserted + report.updated, "row", "rows"),
                    self.table_name(cx)
                ),
                self.report_view(report, true, palette, cx)
                    .into_any_element(),
            ),
            _ => (
                match (&self.place.table, self.into) {
                    (Some(table), Destination::Existing) => {
                        format!("Import {} into {}", self.file, table.name)
                    }
                    _ => format!("Import {} into a new table", self.file),
                },
                self.mapping_view(palette, cx).into_any_element(),
            ),
        };
        let card = div()
            .id("import")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    if view.picking.take().is_some() {
                        cx.notify();
                    } else {
                        view.close(cx);
                    }
                }
            }))
            .w(px(920.))
            .max_w_full()
            .max_h_full()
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
                    .flex()
                    .flex_col()
                    .gap(px(HAIR))
                    .child(div().title().semibold().child(title))
                    .child(
                        div()
                            .caption()
                            .text_color(rgb(palette.muted))
                            .child(format!(
                                "{} · {}",
                                units::count(records, "row", "rows"),
                                units::count(
                                    u64::try_from(self.mappings.len()).unwrap_or(u64::MAX),
                                    "column",
                                    "columns"
                                )
                            )),
                    ),
            )
            .child(body);
        div()
            .id("import-scrim")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p(px(S6))
            .bg(rgba(palette.shadow))
            .occlude()
            .child(card)
    }
}

impl Import {
    /// The columns, where the rows go, and Check.
    fn mapping_view(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let head = |text: &'static str, width: f32| {
            div()
                .w(px(width))
                .flex_none()
                .caption()
                .text_color(rgb(palette.muted))
                .child(text)
        };
        let rows = self
            .mappings
            .iter()
            .zip(new_columns(&self.mappings))
            .enumerate()
            .map(|(i, (m, new))| self.mapping_row(i, m, &new, palette, cx).into_any_element());
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(
                div()
                    .id("import-columns")
                    .max_h(px(300.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .gap(px(S2))
                            .pb(px(S1))
                            .child(head("In the file", 150.))
                            .child(head("Sample", 190.))
                            .map(|line| match self.into {
                                Destination::Existing => line
                                    .child(head("Type", 130.))
                                    .child(head("Goes into", 220.))
                                    .child(head("Check", 120.)),
                                Destination::New => {
                                    line.child(head("Becomes", 220.)).child(head("Type", 130.))
                                }
                            }),
                    )
                    .children(rows),
            )
            .child(self.destination_view(palette, cx))
            .children(match &self.step {
                Step::Failed(message) => Some(
                    div()
                        .body()
                        .text_color(rgb(palette.danger))
                        .child(message.to_string()),
                ),
                _ => None,
            })
            .child(self.mapping_buttons(palette, cx))
    }

    /// One file column: its name, sample, type, where it goes, and the
    /// check.
    fn mapping_row(
        &self,
        i: usize,
        m: &Mapping,
        new: &str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let target = m
            .target
            .and_then(|t| self.columns().get(t))
            .map(|(name, type_name)| (&**name, &**type_name));
        let kind = format!(
            "{}{}",
            type_for(self.place.dialect, m.kind),
            if m.guess.other_dates > 0 { "?" } else { "" }
        );
        div()
            .flex()
            .items_center()
            .gap(px(S2))
            .py(px(S1))
            .border_t_1()
            .border_color(rgb(palette.line))
            .child(
                div()
                    .w(px(150.))
                    .flex_none()
                    .mono()
                    .truncate()
                    .child(m.name.to_string()),
            )
            .child(
                div()
                    .w(px(190.))
                    .flex_none()
                    .mono()
                    .truncate()
                    .text_color(rgb(palette.muted))
                    .child(m.sample.to_string()),
            )
            .map(|row| match self.into {
                Destination::New => row
                    .child(
                        div()
                            .w(px(220.))
                            .flex_none()
                            .mono()
                            .truncate()
                            .child(new.to_owned()),
                    )
                    .child(
                        div()
                            .w(px(130.))
                            .flex_none()
                            .relative()
                            .child(picker(
                                ("import-kind", i),
                                kind,
                                palette,
                                cx.listener(move |view, _, _, cx| {
                                    view.toggle_pick(Pick::Kind(i), cx);
                                }),
                            ))
                            .children(self.pick_menu(i, palette, cx)),
                    ),
                Destination::Existing => {
                    let (words, warn) = check_words(self.place.dialect, m, target);
                    let into = target.map_or_else(
                        || "— skip —".to_owned(),
                        |(name, type_name)| format!("{name} ({type_name})"),
                    );
                    row.child(div().w(px(130.)).flex_none().mono().truncate().child(kind))
                        .child(
                            div()
                                .w(px(220.))
                                .flex_none()
                                .relative()
                                .child(picker(
                                    ("import-into", i),
                                    into,
                                    palette,
                                    cx.listener(move |view, _, _, cx| {
                                        view.toggle_pick(Pick::Target(i), cx);
                                    }),
                                ))
                                .children(self.pick_menu(i, palette, cx)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .body()
                                .text_color(rgb(if warn {
                                    palette.warning
                                } else if target.is_some() {
                                    palette.ok
                                } else {
                                    palette.muted
                                }))
                                .child(words),
                        )
                }
            })
    }

    fn toggle_pick(&mut self, pick: Pick, cx: &mut Context<Self>) {
        self.picking = (self.picking != Some(pick)).then_some(pick);
        cx.notify();
    }

    /// The menu open on mapping `i`, if any: table columns to go into, or
    /// kinds of column to make.
    fn pick_menu(&self, i: usize, palette: &Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let pick = self
            .picking
            .filter(|p| matches!(p, Pick::Target(at) | Pick::Kind(at) if *at == i))?;
        let taken: Vec<usize> = self
            .mappings
            .iter()
            .enumerate()
            .filter(|(j, _)| *j != i)
            .filter_map(|(_, m)| m.target)
            .collect();
        let items: Vec<AnyElement> = match pick {
            Pick::Target(_) => std::iter::once((None, "— skip —".to_owned()))
                .chain(
                    self.columns()
                        .iter()
                        .enumerate()
                        .filter(|(t, _)| !taken.contains(t))
                        .map(|(t, (name, type_name))| (Some(t), format!("{name} ({type_name})"))),
                )
                .enumerate()
                .map(|(n, (target, label))| {
                    menu_row(("import-target", n), label, None, true, palette)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if let Some(m) = view.mappings.get_mut(i) {
                                m.target = target;
                                m.matched = None;
                                view.picking = None;
                                view.step = Step::Mapping;
                            }
                            cx.notify();
                        }))
                        .into_any_element()
                })
                .collect(),
            Pick::Kind(_) => KINDS
                .iter()
                .enumerate()
                .map(|(n, kind)| {
                    let kind = *kind;
                    menu_row(
                        ("import-kind-pick", n),
                        type_for(self.place.dialect, kind),
                        None,
                        true,
                        palette,
                    )
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if let Some(m) = view.mappings.get_mut(i) {
                            m.kind = kind;
                            view.picking = None;
                            view.step = Step::Mapping;
                        }
                        cx.notify();
                    }))
                    .into_any_element()
                })
                .collect(),
        };
        Some(
            div()
                .absolute()
                .top_full()
                .left_0()
                .child(
                    deferred(
                        anchored().child(
                            menu_panel(palette)
                                .id("import-pick")
                                .occlude()
                                .max_h(px(260.))
                                .overflow_y_scroll()
                                .children(items),
                        ),
                    )
                    .with_priority(2),
                )
                .into_any_element(),
        )
    }

    /// Existing table or a new one, and how it goes.
    fn destination_view(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let key = self
            .place
            .table
            .as_ref()
            .map_or(&[][..], |table| table.key.as_slice());
        let existing_words = if key.is_empty() {
            "Every record is a new row: the table has no key to match rows by.".to_owned()
        } else {
            let key = key.join(", ");
            format!(
                "A record whose {key} is already in the table updates that row (ON CONFLICT ({key}) DO UPDATE)."
            )
        };
        let option = |id: &'static str, into: Destination, title: String, words: String| {
            let on = self.into == into;
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(HAIR))
                .p(px(S3))
                .rounded(px(RADIUS))
                .border_1()
                .border_color(rgb(if on { palette.accent } else { palette.border }))
                .when(on, |d| d.bg(rgb(palette.chip)))
                .cursor_pointer()
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.into = into;
                    view.picking = None;
                    view.step = Step::Mapping;
                    cx.notify();
                }))
                .child(div().semibold().child(title))
                .child(div().caption().text_color(rgb(palette.muted)).child(words))
        };
        let delimiter = match self.delimiter {
            ',' => "comma",
            ';' => "semicolon",
            '\t' => "tab",
            _ => "bar",
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(div().caption().text_color(rgb(palette.muted)).child("The first line is"))
                    .child(segmented(
                        palette,
                        "import-first-line",
                        [(true, "Column names", None), (false, "A row", None)],
                        self.header,
                        cx,
                        |view, names, _, cx| view.first_line_is(names, cx),
                    )),
            )
            .children(self.place.table.as_ref().map(|table| {
                div()
                    .flex()
                    .gap(px(S3))
                    .child(option("import-existing", Destination::Existing, format!("Existing table {}", table.name), existing_words))
                    .child(option("import-new", Destination::New, "New table".to_owned(), "CREATE TABLE from the types above, in this schema.".to_owned()))
            }))
            .when(self.into == Destination::New, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(S2))
                        .child(div().caption().text_color(rgb(palette.muted)).child("New table's name"))
                        // Entity handles are cheap references.
                        .child(div().w(px(260.)).child(self.new_name.clone())),
                )
            })
            .child(div().caption().text_color(rgb(palette.muted)).child(format!(
                "{} · UTF-8 · {delimiter} · empty fields are NULL. Check tries every row and writes nothing.",
                units::bytes(self.bytes),
            )))
    }

    fn mapping_buttons(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let checking = matches!(self.step, Step::Checking { .. } | Step::Importing { .. });
        let records = self.records;
        let plan = self.plan(cx).is_some();
        div()
            .flex()
            .items_center()
            .gap(px(S2))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .caption()
                    .tabular()
                    .text_color(rgb(palette.muted))
                    .truncate()
                    .debug_selector(|| "import-progress".to_owned())
                    .children(progress_words(self)),
            )
            .child(
                Button::new("import-cancel", "Cancel")
                    .kind(ButtonKind::Secondary)
                    .keys("esc")
                    .render(palette)
                    .debug_selector(|| "import-cancel".to_owned())
                    .on_click(cx.listener(move |view, _, _, cx| {
                        // While the server is at it, Cancel stops it and
                        // keeps the columns as they are.
                        if checking {
                            view.stop(cx);
                        } else {
                            view.close(cx);
                        }
                    })),
            )
            .child(
                Button::new(
                    "import-check",
                    format!("Check all {}", units::count(records, "row", "rows")),
                )
                .kind(ButtonKind::Primary)
                .disabled(checking || !plan || self.again.is_some())
                .render(palette)
                .debug_selector(|| "import-check".to_owned())
                .on_click(cx.listener(|view, _, _, cx| view.press(false, cx))),
            )
    }

    /// What the check found, or the import did: the counts, the rows that
    /// failed and why, and what to do next.
    fn report_view(
        &self,
        report: &Report,
        done: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let rejected = report.failed;
        let good = report.inserted + report.updated;
        let went = went_words(report, done);
        let next = match (done, rejected) {
            (true, 0) => "Every row went in.".to_owned(),
            (true, _) => format!(
                "{} left out: save them to fix and import again.",
                units::count(rejected, "row was", "rows were")
            ),
            (false, 0) => "Nothing is written yet.".to_owned(),
            (false, _) => format!(
                "Nothing is written yet: fix the file and check again, or import the {} good rows and save the rest to a file.",
                units::grouped(good)
            ),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(div().body().child(format!("{went} {next}")))
            .children((!report.rejected.is_empty()).then(|| self.rejected_view(report, palette)))
            .children(self.confirm.as_ref().filter(|_| !done).map(|field| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(
                        div()
                            .caption()
                            .text_color(rgb(palette.muted))
                            .child("Type the connection name to import"),
                    )
                    .child(
                        div()
                            .w(px(260.))
                            .debug_selector(|| "import-confirm".to_owned())
                            .child(field.clone()),
                    )
            }))
            .child(self.report_buttons(done, good, rejected, palette, cx))
    }

    fn report_buttons(
        &self,
        done: bool,
        good: u64,
        rejected: u64,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let importing = matches!(self.step, Step::Importing { .. });
        let named = self.is_named(cx);
        div()
            .flex()
            .justify_end()
            .gap(px(S2))
            .child(
                Button::new("import-close", if done { "Close" } else { "Back" })
                    .kind(ButtonKind::Secondary)
                    .render(palette)
                    .debug_selector(|| "import-close".to_owned())
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if done {
                            view.close(cx);
                        } else {
                            view.step = Step::Mapping;
                            cx.notify();
                        }
                    })),
            )
            .when(rejected > 0, |d| {
                d.child(
                    Button::new("import-save", "Save rejected rows…")
                        .kind(ButtonKind::Secondary)
                        .render(palette)
                        .debug_selector(|| "import-save".to_owned())
                        .on_click(
                            cx.listener(|view, _, window, cx| view.save_rejected(window, cx)),
                        ),
                )
            })
            .when(!done, |d| {
                d.child(
                    Button::new(
                        "import-go",
                        if importing {
                            "Importing…".to_owned()
                        } else {
                            format!("Import {}", units::count(good, "row", "rows"))
                        },
                    )
                    .kind(ButtonKind::Primary)
                    .disabled(importing || good == 0 || !named)
                    .render(palette)
                    .debug_selector(|| "import-go".to_owned())
                    .on_click(cx.listener(|view, _, _, cx| view.press(true, cx))),
                )
            })
    }

    /// Each rejected row: its line, column, value and the server's words;
    /// then how many more of each kind.
    fn rejected_view(&self, report: &Report, palette: &Palette) -> impl IntoElement {
        let rows = report.rejected.iter().map(|r| {
            let (column, value) = rejected_value(self, r);
            rejected_row(r, column, value, palette)
        });
        let more = more_words(report).map(|words| {
            div()
                .pt(px(S1))
                .caption()
                .text_color(rgb(palette.muted))
                .child(words)
        });
        div()
            .id("import-rejected")
            .max_h(px(320.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .p(px(S2))
            .px(px(S4))
            .rounded(px(RADIUS))
            .border_1()
            .border_color(rgb(palette.border))
            .child(
                div()
                    .flex()
                    .gap(px(S3))
                    .pb(px(S1))
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child(div().w(px(80.)).child("Line"))
                    .child(div().w(px(120.)).child("Column"))
                    .child(div().w(px(160.)).child("Value"))
                    .child(div().flex_1().child("Why")),
            )
            .children(rows)
            .children(more)
    }
}

/// "418 new rows, 2 updated.": what goes in, or went.
fn went_words(report: &Report, done: bool) -> String {
    let new = units::count(report.inserted, "new row", "new rows");
    match (report.updated, done) {
        (0, _) => format!("{new}."),
        (updated, true) => format!("{new}, {} updated.", units::grouped(updated)),
        (updated, false) => format!("{new}, {} to update.", units::grouped(updated)),
    }
}

/// How far reading the file, or the check or import, has got.
fn progress_words(dialog: &Import) -> Option<String> {
    let (progress, doing) = match &dialog.step {
        Step::Reading { read, size, .. } => {
            return Some(format!(
                "Reading {}: {} of {}",
                dialog.file,
                units::bytes(*read),
                units::bytes(*size)
            ));
        }
        Step::Checking { progress, .. } => (progress, Doing::Check),
        Step::Importing { progress, .. } => (progress, Doing::Import),
        _ => return None,
    };
    Some(progress_said(*progress, dialog.records, doing))
}

#[derive(Debug, Clone, Copy)]
enum Doing {
    Check,
    Import,
}

/// How far a check or import has got, of a file of `records` rows. Once
/// every row is sent the server indexes them and sets repeats aside
/// before the first is tried, which takes a while on a large file: that
/// is said, so the line doesn't sit on "all sent" looking stuck.
fn progress_said(progress: Progress, records: u64, doing: Doing) -> String {
    let (verb, noun) = match doing {
        Doing::Check => ("Checked", "check"),
        Doing::Import => ("Imported", "import"),
    };
    match progress {
        Progress::Starting => "Starting…".to_owned(),
        Progress::Sent(sent) if sent >= records => format!(
            "Sent all {} rows; getting them ready to {noun}…",
            units::grouped(sent)
        ),
        Progress::Sent(sent) => format!(
            "Sending rows: {} of {}",
            units::grouped(sent),
            units::grouped(records)
        ),
        Progress::Tried { done, of } => format!(
            "{verb} {} of {} rows",
            units::grouped(done),
            units::grouped(of)
        ),
    }
}

/// The file column a rejection names (by its place among the plan's
/// columns) and the record's value there, as the server sent it back.
fn rejected_value(dialog: &Import, rejected: &crate::db::Rejected) -> (String, String) {
    let mut planned = dialog
        .mappings
        .iter()
        .filter(|m| m.target.is_some() || dialog.into == Destination::New);
    let Some(mapping) = rejected.column.and_then(|c| planned.nth(c)) else {
        return (String::new(), String::new());
    };
    let value = rejected
        .value
        .as_deref()
        .map_or_else(|| "(empty)".to_owned(), str::to_owned);
    (mapping.name.to_string(), value)
}

fn rejected_row(
    r: &crate::db::Rejected,
    column: String,
    value: String,
    palette: &Palette,
) -> impl IntoElement {
    div()
        .flex()
        .gap(px(S3))
        .py(px(S1))
        .border_t_1()
        .border_color(rgb(palette.line))
        .child(
            div()
                .w(px(80.))
                .flex_none()
                .mono()
                .tabular()
                .text_color(rgb(palette.muted))
                .child(units::grouped(u64::from(r.line))),
        )
        .child(
            div()
                .w(px(120.))
                .flex_none()
                .mono()
                .truncate()
                .child(column),
        )
        .child(
            div()
                .w(px(160.))
                .flex_none()
                .mono()
                .truncate()
                .text_color(rgb(palette.danger))
                .child(value),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .caption()
                .mono()
                .child(r.message.to_string()),
        )
}

/// "+ 32 more: 30 bad dates, 2 failed checks", for the rejections not
/// listed one by one.
fn more_words(report: &Report) -> Option<String> {
    let shown = u64::try_from(report.rejected.len()).unwrap_or(u64::MAX);
    let all = report.failed;
    if all <= shown {
        return None;
    }
    let kinds: Vec<String> = report
        .kinds
        .iter()
        .filter_map(|(code, column, count)| {
            let listed = report
                .rejected
                .iter()
                .filter(|r| &r.code == code && r.column == *column)
                .count();
            let left = count.saturating_sub(u64::try_from(listed).unwrap_or(0));
            (left > 0).then(|| words_for(code, left))
        })
        .collect();
    Some(format!(
        "+ {} more: {}",
        units::grouped(all - shown),
        kinds.join(", ")
    ))
}

/// A cell that opens a menu.
fn picker(
    id: (&'static str, usize),
    label: String,
    palette: &Palette,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let selector = format!("{}-{}", id.0, id.1);
    div()
        .id(id)
        .debug_selector(move || selector)
        .h(px(26.))
        .px(px(S2))
        .flex()
        .items_center()
        .gap(px(S1))
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(palette.border))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(palette.hover)))
        .on_click(on_click)
        .child(div().flex_1().min_w_0().mono().truncate().child(label))
        .child(crate::ui::icon(
            crate::assets::Icon::ChevronDown,
            ICON_SMALL,
            palette.muted,
        ))
}

/// Each file column's table column, by place: for tests.
#[cfg(test)]
pub(super) fn targets(dialog: &Import) -> Vec<Option<usize>> {
    dialog.mappings.iter().map(|m| m.target).collect()
}

/// Why the dialog stopped, if it did: for tests.
#[cfg(test)]
pub(super) fn failure(dialog: &Import) -> Option<String> {
    match &dialog.step {
        Step::Failed(message) => Some(message.to_string()),
        _ => None,
    }
}

/// The dialog's step and progress, said: for tests.
#[cfg(all(test, feature = "server-tests"))]
pub(super) fn state(dialog: &Import) -> String {
    let step = match &dialog.step {
        Step::Reading { .. } => "reading",
        Step::Mapping => "mapping",
        Step::Checking { .. } => "checking",
        Step::Checked(_) => "checked",
        Step::Importing { .. } => "importing",
        Step::Imported(_) => "imported",
        Step::Failed(why) => why,
    };
    format!("{step}: {:?}", progress_words(dialog))
}

/// The file has been read and its columns mapped: for tests.
#[cfg(all(test, feature = "server-tests"))]
pub(super) const fn mapped(dialog: &Import) -> bool {
    matches!(dialog.step, Step::Mapping)
}

/// The records to import, once the file is read as a person said: for tests.
#[cfg(all(test, feature = "server-tests"))]
pub(super) const fn records_of(dialog: &Import) -> Option<u64> {
    if dialog.again.is_none() && mapped(dialog) {
        Some(dialog.records)
    } else {
        None
    }
}

/// A check or an import has answered: for tests.
#[cfg(all(test, feature = "server-tests"))]
pub(super) const fn reported(dialog: &Import) -> bool {
    matches!(
        dialog.step,
        Step::Checked(_) | Step::Imported(_) | Step::Failed(_)
    )
}

/// What the last check or import counted: inserted, updated, rejected.
#[cfg(all(test, feature = "server-tests"))]
pub(super) fn counts(dialog: &Import) -> Option<(u64, u64, u64)> {
    match &dialog.step {
        Step::Checked(r) | Step::Imported(r) => Some((r.inserted, r.updated, r.failed)),
        _ => None,
    }
}

/// What the server said of each rejected record: for tests.
#[cfg(all(test, feature = "server-tests"))]
pub(super) fn said(dialog: &Import) -> Vec<String> {
    match &dialog.step {
        Step::Checked(r) | Step::Imported(r) => r
            .rejected
            .iter()
            .map(|r| format!("{}: {} ({})", r.line, r.message, r.code))
            .collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::{Mapping, check_words, column_name, mappings, new_columns};
    use sequelizer_engine::import::{Kind, Parser, Record, Survey};

    #[test]
    fn file_columns_are_matched_guessed_and_checked() {
        let mut survey = Survey::default();
        let mut parser = Parser::new(',');
        let mut learn = |r: &Record| survey.add(r);
        parser
            .feed(
                b"code,discount,starts,notes\nSPRING10,10,2027-03-01,a\nEASTER5,5,31/03/2027,b\n",
                &mut learn,
            )
            .unwrap();
        parser.finish(&mut learn).unwrap();
        let file = survey.finish().unwrap();
        let found = mappings(
            &file.columns,
            &["code", "percent_off", "starts_on", "channel"],
        );
        let summary: Vec<_> = found
            .iter()
            .map(|m| (&*m.name, &*m.sample, m.kind, m.target))
            .collect();
        assert_eq!(
            summary,
            [
                ("code", "SPRING10, EASTER5", Kind::Text, Some(0)),
                ("discount", "10, 5", Kind::Integer, None),
                ("starts", "2027-03-01, 31/03/2027", Kind::Date, Some(2)),
                ("notes", "a, b", Kind::Text, None),
            ]
        );
        let words =
            |m: &Mapping, target| check_words(sequelizer_engine::Dialect::Postgres, m, target);
        assert_eq!(
            words(&found[0], Some(("code", "text"))),
            ("matches".to_owned(), false)
        );
        assert_eq!(
            words(&found[2], Some(("starts_on", "date"))),
            ("1 value in another date format".to_owned(), true)
        );
        assert_eq!(
            words(&found[0], Some(("percent_off", "integer"))),
            (
                "percent_off is integer: some values may not fit".to_owned(),
                true
            )
        );
        assert_eq!(words(&found[3], None), ("not imported".to_owned(), false));
        assert_eq!(column_name("Spring Promos 2027"), "spring_promos_2027");

        // A new table can't have two columns alike.
        let named = |name: &str| Mapping {
            name: name.into(),
            ..mappings(&file.columns, &[]).swap_remove(0)
        };
        let made = new_columns(&["Total", "total", "", "total ", "total_2"].map(named));
        assert_eq!(made, ["total", "total_2", "column", "total_3", "total_2_2"]);
    }
}

#[cfg(test)]
mod progress_tests {
    use super::{Doing, Progress, Report, progress_said, went_words};

    #[test]
    fn what_went_in_is_a_sentence() {
        let report = |inserted, updated| Report {
            inserted,
            updated,
            ..Report::default()
        };
        assert_eq!(went_words(&report(1, 0), true), "1 new row.");
        assert_eq!(
            went_words(&report(1418, 2), false),
            "1,418 new rows, 2 to update."
        );
        assert_eq!(went_words(&report(0, 2), true), "0 new rows, 2 updated.");
    }

    #[test]
    fn the_line_says_what_the_server_is_doing() {
        assert_eq!(
            progress_said(Progress::Sent(500), 4_000_000, Doing::Check),
            "Sending rows: 500 of 4,000,000"
        );
        assert_eq!(
            progress_said(Progress::Sent(4_000_000), 4_000_000, Doing::Import),
            "Sent all 4,000,000 rows; getting them ready to import…"
        );
        assert_eq!(
            progress_said(
                Progress::Tried {
                    done: 2000,
                    of: 4_000_000
                },
                4_000_000,
                Doing::Check
            ),
            "Checked 2,000 of 4,000,000 rows"
        );
    }
}
