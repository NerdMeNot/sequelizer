//! Importing a CSV (or other delimited) file into the table: which file
//! column goes into which table column, a guess at each column's type,
//! then a check of every record on the server (rolled back) that says
//! line by line what wouldn't go in, then the import itself. The rows
//! that wouldn't go in can be saved to a file to fix.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{
    AnyElement, Context, Entity, FocusHandle, Focusable as _, IntoElement, KeyDownEvent,
    ParentElement, Styled, Task, Window, anchored, deferred, div, prelude::*, px, rgb, rgba,
};
use sequelizer_engine::import::{Delimited, Guess, Kind, Matched, Record, match_column};

use super::{TableEvent, TableView};
use crate::db::{
    Connection, ImportPlan, Imported, Report, TableRead, may_hold, type_for, words_for,
};
use crate::field::TextField;
use crate::theme::Palette;
use crate::theme::size::{RADIUS, RADIUS_LARGE, S1, S2, S3, S4, S6};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind as ButtonKind, menu_panel, menu_row, popover_shadow};
use crate::units;

/// The largest file read for an import: past it, COPY from psql is the
/// tool.
const LARGEST: u64 = 256 * 1024 * 1024;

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
    Mapping,
    Checking { _task: Task<()> },
    Checked(Report),
    Importing { _task: Task<()> },
    Imported(Report),
    Failed(Box<str>),
}

/// The dialog's state.
pub(in crate::shell) struct ImportDialog {
    file: Box<str>,
    bytes: u64,
    records: Arc<[Record]>,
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
    /// Asked of the shell: import (`true`) or only check.
    commit: bool,
    saving: Option<Task<()>>,
}

/// Each file column's first two different values, shortened.
fn sample(file: &Delimited, i: usize) -> Box<str> {
    let mut seen: Vec<&str> = Vec::with_capacity(2);
    for value in file.values(i).filter(|v| !v.is_empty()) {
        if !seen.contains(&value) {
            seen.push(value);
        }
        if seen.len() == 2 {
            break;
        }
    }
    let joined = seen.join(", ");
    match joined.char_indices().nth(40) {
        Some((at, _)) => format!("{}…", joined.get(..at).unwrap_or_default()).into(),
        None => joined.into(),
    }
}

/// The file's columns matched to `columns` (each a name), and guessed.
fn mappings(file: &Delimited, columns: &[&str]) -> Vec<Mapping> {
    let mut taken = Vec::new();
    (0..file.columns)
        .map(|i| {
            let name = file.name(i);
            let guess = Guess::of(file.values(i).take(10_000));
            let found = match_column(&name, columns, &taken);
            if let Some((at, _)) = found {
                taken.push(at);
            }
            Mapping {
                sample: sample(file, i),
                guess,
                kind: guess.kind,
                target: found.map(|(at, _)| at),
                matched: found.map(|(_, how)| how),
                name: name.into(),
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

/// What the Check column says of a mapping, and whether it is a warning.
fn check_words(mapping: &Mapping, target: Option<(&str, &str)>) -> (String, bool) {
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
    if !may_hold(type_name, mapping.guess.kind) {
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

impl TableView {
    /// Import: the file to read, from an open panel.
    pub(in crate::shell) fn choose_import(window: &Window, cx: &Context<Self>) {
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
                view.update_in(cx, |_, window, cx| Self::read_import(path, window, cx))
                    .ok();
            }
        })
        .detach();
    }

    /// Reads `path` off the UI thread, then opens the dialog on it, or
    /// on why it can't be read.
    pub(in crate::shell) fn read_import(path: PathBuf, window: &Window, cx: &Context<Self>) {
        let name = path.file_name().map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        let reading = cx.background_spawn(async move {
            let bytes = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
            if bytes > LARGEST {
                return Err(format!(
                    "it is {} MB, too large to import here; COPY from psql reads a file as it goes",
                    bytes / (1024 * 1024)
                ));
            }
            let read = std::fs::read(&path).map_err(|e| e.to_string())?;
            let file = sequelizer_engine::import::read(&read).map_err(|e| e.to_string())?;
            Ok((bytes, file))
        });
        cx.spawn_in(window, async move |view, cx| {
            let read = reading.await;
            view.update_in(cx, |view, window, cx| {
                let (bytes, file, failed) = match read {
                    Ok((bytes, file)) => (bytes, file, None),
                    Err(message) => (0, Delimited::default(), Some(message)),
                };
                view.open_import(&name, bytes, file, window, cx);
                if let Some(message) = failed {
                    view.import_failed(format!("{name} can't be imported: {message}.").into(), cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn open_import(
        &mut self,
        name: &str,
        bytes: u64,
        file: Delimited,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(table) = self.table() else {
            return;
        };
        let names: Vec<&str> = table
            .details()
            .columns
            .iter()
            .filter(|c| c.readable && c.editable())
            .map(|c| &*c.name)
            .collect();
        let mappings = mappings(&file, &names);
        let appearance = self.appearance;
        let suggested = column_name(name.rsplit_once('.').map_or(name, |(stem, _)| stem));
        let new_name = cx.new(|cx| {
            TextField::new(&suggested, cx)
                .mono()
                .with_appearance(appearance)
        });
        let confirm = self.confirm.as_ref().map(|name| {
            cx.new(|cx| {
                TextField::new("", cx)
                    .mono()
                    .with_placeholder(name.clone())
                    .with_appearance(appearance)
            })
        });
        let focus = cx.focus_handle();
        focus.focus(window);
        self.import = Some(ImportDialog {
            file: name.into(),
            bytes,
            delimiter: file.delimiter,
            header: file.header.is_some(),
            records: file.records.into(),
            mappings,
            into: Destination::Existing,
            new_name,
            confirm,
            picking: None,
            focus,
            step: Step::Mapping,
            commit: false,
            saving: None,
        });
        // SEQUELIZER_DEV_DATA_OPEN=import!:<path> presses Check too, for
        // screenshots. For development, never in normal use.
        if std::env::var("SEQUELIZER_DEV_DATA_OPEN").is_ok_and(|v| v.starts_with("import!:")) {
            self.press_import(false, cx);
        }
        cx.notify();
    }

    fn close_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let imported = matches!(
            self.import.as_ref().map(|d| &d.step),
            Some(Step::Imported(_))
        );
        self.import = None;
        self.grid.read(cx).focus_handle(cx).focus(window);
        if imported {
            // The rows as they are now.
            cx.emit(TableEvent::Filtered);
        }
        cx.notify();
    }

    /// The plan the dialog makes: each mapped file column, into the table
    /// or a new one.
    fn import_plan(&self, dialog: &ImportDialog, cx: &gpui::App) -> Option<ImportPlan> {
        let table = self.table()?;
        let details = table.details();
        // The table the rows are read from: where they go back to.
        let (source, _) = self.grid.read(cx).export_source()?;
        let editable: Vec<_> = details
            .columns
            .iter()
            .filter(|c| c.readable && c.editable())
            .collect();
        // The plan's own copies of the names: it travels to the
        // connection's task.
        let (table_name, columns, key): (Box<str>, Vec<_>, Vec<Box<str>>) = match dialog.into {
            Destination::Existing => (
                source.name.clone(),
                dialog
                    .mappings
                    .iter()
                    .enumerate()
                    .filter_map(|(i, m)| {
                        let column = editable.get(m.target?)?;
                        Some((i, column.name.clone(), column.type_name.clone()))
                    })
                    .collect(),
                source.key.columns.iter().map(|k| k.name.clone()).collect(),
            ),
            Destination::New => (
                dialog.new_name.read(cx).text().trim().into(),
                dialog
                    .mappings
                    .iter()
                    .enumerate()
                    .map(|(i, m)| (i, column_name(&m.name).into(), type_for(m.kind).into()))
                    .collect(),
                Vec::new(),
            ),
        };
        if columns.is_empty() || table_name.is_empty() {
            return None;
        }
        Some(ImportPlan {
            schema: source.schema.clone(),
            table: table_name,
            columns,
            create: dialog.into == Destination::New,
            key,
        })
    }

    /// Check or Import pressed: the shell, which holds the connection,
    /// runs it.
    fn press_import(&mut self, commit: bool, cx: &mut Context<Self>) {
        let named = self.import.as_ref().is_none_or(|d| {
            !commit
                || match (&d.confirm, &self.confirm) {
                    (Some(field), Some(name)) => field.read(cx).text() == name.as_ref(),
                    _ => true,
                }
        });
        if let Some(dialog) = self.import.as_mut()
            && named
            && !matches!(dialog.step, Step::Checking { .. } | Step::Importing { .. })
        {
            dialog.commit = commit;
            dialog.picking = None;
            cx.emit(TableEvent::Import);
        }
    }

    /// Runs the check or the import on `connection`.
    pub(in crate::shell) fn run_import(
        &mut self,
        connection: &Connection,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self.import.as_ref() else {
            return;
        };
        let Some(plan) = self.import_plan(dialog, cx) else {
            self.import_failed(
                "Nothing to import: no file column goes into the table.".into(),
                cx,
            );
            return;
        };
        let commit = dialog.commit;
        let running = connection.import(plan, &dialog.records, commit);
        let task = cx.spawn_in(window, async move |view, cx| {
            let imported = running.await;
            view.update(cx, |view, cx| view.import_done(imported, cx))
                .ok();
        });
        if let Some(dialog) = self.import.as_mut() {
            dialog.step = if commit {
                Step::Importing { _task: task }
            } else {
                Step::Checking { _task: task }
            };
        }
        cx.notify();
    }

    fn import_failed(&mut self, message: Box<str>, cx: &mut Context<Self>) {
        if let Some(dialog) = self.import.as_mut() {
            dialog.step = Step::Failed(message);
        }
        cx.notify();
    }

    fn import_done(
        &mut self,
        imported: Result<Imported, sequelizer_pg::Error>,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self.import.as_mut() else {
            return;
        };
        dialog.step = match imported {
            Ok(Imported::Done(report)) if dialog.commit => Step::Imported(report),
            Ok(Imported::Done(report)) => Step::Checked(report),
            Ok(Imported::InTransaction) => Step::Failed(
                "A query tab began a transaction that hasn't ended. Commit or roll it back there first: importing here would commit it too. Nothing was imported.".into(),
            ),
            Err(error) => Step::Failed(format!("Nothing was imported: {error}").into()),
        };
        cx.notify();
    }

    /// Save rejected.csv: the records that wouldn't go in, as they were
    /// in the file, with its header.
    fn save_rejected(&mut self, window: &Window, cx: &Context<Self>) {
        let Some(dialog) = self.import.as_ref() else {
            return;
        };
        let lines = match &dialog.step {
            Step::Checked(report) | Step::Imported(report) => &report.lines,
            _ => return,
        };
        let names: Vec<String> = dialog.mappings.iter().map(|m| m.name.to_string()).collect();
        let columns: Vec<(&str, sequelizer_engine::export::Kind)> = names
            .iter()
            .map(|n| (n.as_str(), sequelizer_engine::export::Kind::Text))
            .collect();
        let writer = sequelizer_engine::export::Writer {
            format: sequelizer_engine::export::Format::Csv,
            columns: &columns,
        };
        let mut text = String::new();
        writer.header(&mut text);
        for record in dialog
            .records
            .iter()
            .filter(|r| lines.binary_search(&r.line).is_ok())
        {
            let values: Vec<Option<&str>> = record.fields.iter().map(|f| Some(&**f)).collect();
            writer.row(&values, &mut text);
        }
        let stem = dialog
            .file
            .rsplit_once('.')
            .map_or(&*dialog.file, |(stem, _)| stem);
        let asked = cx.prompt_for_new_path(
            &super::export::downloads(),
            Some(&format!("{stem}-rejected.csv")),
        );
        let task = cx.spawn_in(window, async move |_, cx| {
            if let Ok(Ok(Some(path))) = asked.await {
                // Written off the UI thread; a failure leaves no file, and
                // the rows are still in the dialog to save again.
                cx.background_spawn(async move { std::fs::write(path, text) })
                    .await
                    .ok();
            }
        });
        if let Some(dialog) = self.import.as_mut() {
            dialog.saving = Some(task);
        }
    }
}

// ---- The dialog's view ----

impl TableView {
    pub(super) fn import_view(
        &self,
        dialog: &ImportDialog,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let records = u64::try_from(dialog.records.len()).unwrap_or(u64::MAX);
        let (title, body): (String, AnyElement) = match &dialog.step {
            Step::Checked(report) => (
                format!(
                    "Checked: {} would fail",
                    units::count(
                        u64::try_from(report.lines.len()).unwrap_or(u64::MAX),
                        "row",
                        "rows"
                    )
                ),
                self.report_view(dialog, report, false, palette, cx)
                    .into_any_element(),
            ),
            Step::Imported(report) => (
                format!(
                    "Imported {} into {}",
                    units::count(report.inserted + report.updated, "row", "rows"),
                    self.name
                ),
                self.report_view(dialog, report, true, palette, cx)
                    .into_any_element(),
            ),
            _ => (
                format!("Import {} into {}", dialog.file, self.name),
                self.mapping_view(dialog, palette, cx).into_any_element(),
            ),
        };
        let card = div()
            .id("import")
            .track_focus(&dialog.focus)
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    if view.import.as_ref().is_some_and(|d| d.picking.is_some()) {
                        if let Some(d) = view.import.as_mut() {
                            d.picking = None;
                        }
                        cx.notify();
                    } else {
                        view.close_import(window, cx);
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
                    .gap(px(2.))
                    .child(div().title().semibold().child(title))
                    .child(
                        div()
                            .caption()
                            .text_color(rgb(palette.muted))
                            .child(format!(
                                "{} · {}",
                                units::count(records, "row", "rows"),
                                units::count(
                                    u64::try_from(dialog.mappings.len()).unwrap_or(u64::MAX),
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
            .into_any_element()
    }

    /// The columns, where the rows go, and Check.
    fn mapping_view(
        &self,
        dialog: &ImportDialog,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let details = self.table().map(TableRead::details);
        let editable: Vec<(&str, &str)> = details
            .map(|d| {
                d.columns
                    .iter()
                    .filter(|c| c.readable && c.editable())
                    .map(|c| (&*c.name, &*c.type_name))
                    .collect()
            })
            .unwrap_or_default();
        let head = |text: &'static str, width: f32| {
            div()
                .w(px(width))
                .flex_none()
                .caption()
                .text_color(rgb(palette.muted))
                .child(text)
        };
        let rows = dialog
            .mappings
            .iter()
            .enumerate()
            .map(|(i, m)| Self::mapping_row(dialog, i, m, &editable, palette, cx));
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
                            .child(head("Type", 130.))
                            .child(head("Goes into", 220.))
                            .child(head("Check", 120.)),
                    )
                    .children(rows),
            )
            .child(self.destination_view(dialog, palette, cx))
            .children(match &dialog.step {
                Step::Failed(message) => Some(
                    div()
                        .body()
                        .text_color(rgb(palette.danger))
                        .child(message.to_string()),
                ),
                _ => None,
            })
            .child(self.mapping_buttons(dialog, palette, cx))
    }

    /// One file column: its name, sample, type, where it goes, and the
    /// check.
    fn mapping_row(
        dialog: &ImportDialog,
        i: usize,
        m: &Mapping,
        editable: &[(&str, &str)],
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let target = m.target.and_then(|t| editable.get(t).copied());
        let (words, warn) = match dialog.into {
            Destination::Existing => check_words(m, target),
            Destination::New => (format!("new column {}", column_name(&m.name)), false),
        };
        let into_label = match (dialog.into, target) {
            (Destination::New, _) => format!("{} ({})", column_name(&m.name), type_for(m.kind)),
            (Destination::Existing, Some((name, type_name))) => format!("{name} ({type_name})"),
            (Destination::Existing, None) => "— skip —".to_owned(),
        };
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
            .child(div().w(px(130.)).flex_none().child(picker(
                ("import-kind", i),
                format!(
                    "{}{}",
                    type_for(m.kind),
                    if m.guess.other_dates > 0 { "?" } else { "" }
                ),
                dialog.into == Destination::New,
                palette,
                cx.listener(move |view, _, _, cx| view.toggle_pick(Pick::Kind(i), cx)),
            )))
            .child(
                div()
                    .w(px(220.))
                    .flex_none()
                    .relative()
                    .child(picker(
                        ("import-into", i),
                        into_label,
                        dialog.into == Destination::Existing,
                        palette,
                        cx.listener(move |view, _, _, cx| {
                            view.toggle_pick(Pick::Target(i), cx);
                        }),
                    ))
                    .children(Self::pick_menu(dialog, i, editable, palette, cx)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .body()
                    .text_color(rgb(if warn {
                        palette.warning
                    } else if target.is_some() || dialog.into == Destination::New {
                        palette.ok
                    } else {
                        palette.muted
                    }))
                    .child(words),
            )
    }

    fn toggle_pick(&mut self, pick: Pick, cx: &mut Context<Self>) {
        if let Some(dialog) = self.import.as_mut() {
            dialog.picking = if dialog.picking == Some(pick) {
                None
            } else {
                Some(pick)
            };
            cx.notify();
        }
    }

    /// The menu open on mapping `i`, if any: table columns to go into, or
    /// kinds of column to make.
    fn pick_menu(
        dialog: &ImportDialog,
        i: usize,
        editable: &[(&str, &str)],
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let pick = dialog
            .picking
            .filter(|p| matches!(p, Pick::Target(at) | Pick::Kind(at) if *at == i))?;
        let taken: Vec<usize> = dialog
            .mappings
            .iter()
            .enumerate()
            .filter(|(j, _)| *j != i)
            .filter_map(|(_, m)| m.target)
            .collect();
        let items: Vec<AnyElement> = match pick {
            Pick::Target(_) => std::iter::once((None, "— skip —".to_owned()))
                .chain(
                    editable
                        .iter()
                        .enumerate()
                        .filter(|(t, _)| !taken.contains(t))
                        .map(|(t, (name, type_name))| (Some(t), format!("{name} ({type_name})"))),
                )
                .enumerate()
                .map(|(n, (target, label))| {
                    menu_row(("import-target", n), label, None, true, palette)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if let Some(d) = view.import.as_mut()
                                && let Some(m) = d.mappings.get_mut(i)
                            {
                                m.target = target;
                                m.matched = None;
                                d.picking = None;
                                d.step = Step::Mapping;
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
                    menu_row(("import-kind-pick", n), type_for(kind), None, true, palette)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if let Some(d) = view.import.as_mut()
                                && let Some(m) = d.mappings.get_mut(i)
                            {
                                m.kind = kind;
                                d.picking = None;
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
    fn destination_view(
        &self,
        dialog: &ImportDialog,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let key: Vec<String> =
            self.grid
                .read(cx)
                .export_source()
                .map_or_else(Vec::new, |(source, _)| {
                    source
                        .key
                        .columns
                        .iter()
                        .map(|k| k.name.to_string())
                        .collect()
                });
        let existing_words = if key.is_empty() {
            "Every record is a new row: the table has no key to match rows by.".to_owned()
        } else {
            let key = key.join(", ");
            format!(
                "A record whose {key} is already in the table updates that row (ON CONFLICT ({key}) DO UPDATE)."
            )
        };
        let option = |id: &'static str, into: Destination, title: String, words: String| {
            let on = dialog.into == into;
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(2.))
                .p(px(S3))
                .rounded(px(RADIUS))
                .border_1()
                .border_color(rgb(if on { palette.accent } else { palette.border }))
                .when(on, |d| d.bg(rgb(palette.chip)))
                .cursor_pointer()
                .on_click(cx.listener(move |view, _, _, cx| {
                    if let Some(d) = view.import.as_mut() {
                        d.into = into;
                        d.picking = None;
                        d.step = Step::Mapping;
                    }
                    cx.notify();
                }))
                .child(div().semibold().child(title))
                .child(div().caption().text_color(rgb(palette.muted)).child(words))
        };
        let delimiter = match dialog.delimiter {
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
                    .gap(px(S3))
                    .child(option("import-existing", Destination::Existing, format!("Existing table {}", self.name), existing_words))
                    .child(option("import-new", Destination::New, "New table".to_owned(), "CREATE TABLE from the types above, in this schema.".to_owned())),
            )
            .when(dialog.into == Destination::New, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(S2))
                        .child(div().caption().text_color(rgb(palette.muted)).child("New table's name"))
                        // Entity handles are cheap references.
                        .child(div().w(px(260.)).child(dialog.new_name.clone())),
                )
            })
            .child(div().caption().text_color(rgb(palette.muted)).child(format!(
                "{} · {} KB · UTF-8 · {delimiter} · {} · empty fields are NULL. Every record is tried in one transaction, each on its own: a check rolls back, an import keeps the rows that went in.",
                dialog.file,
                dialog.bytes.div_ceil(1024),
                if dialog.header { "header row" } else { "no header row" },
            )))
    }

    fn mapping_buttons(
        &self,
        dialog: &ImportDialog,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let checking = matches!(dialog.step, Step::Checking { .. } | Step::Importing { .. });
        let records = u64::try_from(dialog.records.len()).unwrap_or(u64::MAX);
        let plan = self.import_plan(dialog, cx).is_some();
        div()
            .flex()
            .justify_end()
            .gap(px(S2))
            .child(
                Button::new("import-cancel", "Cancel")
                    .kind(ButtonKind::Secondary)
                    .keys("esc")
                    .render(palette)
                    .debug_selector(|| "import-cancel".to_owned())
                    .on_click(cx.listener(|view, _, window, cx| view.close_import(window, cx))),
            )
            .child(
                Button::new(
                    "import-check",
                    if checking {
                        "Checking…".to_owned()
                    } else {
                        format!("Check all {}", units::count(records, "row", "rows"))
                    },
                )
                .kind(ButtonKind::Primary)
                .disabled(checking || !plan)
                .render(palette)
                .debug_selector(|| "import-check".to_owned())
                .on_click(cx.listener(|view, _, _, cx| view.press_import(false, cx))),
            )
    }

    /// What the check found, or the import did: the counts, the rows that
    /// failed and why, and what to do next.
    fn report_view(
        &self,
        dialog: &ImportDialog,
        report: &Report,
        done: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let rejected = u64::try_from(report.lines.len()).unwrap_or(u64::MAX);
        let good = report.inserted + report.updated;
        let stat = |label: &'static str, value: u64, color: u32| {
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .caption()
                        .semibold()
                        .text_color(rgb(palette.muted))
                        .child(label),
                )
                .child(
                    div()
                        .title()
                        .semibold()
                        .tabular()
                        .text_color(rgb(color))
                        .child(units::grouped(value)),
                )
        };
        let words = if done {
            format!(
                "{} added, {} updated. {}",
                units::grouped(report.inserted),
                units::grouped(report.updated),
                if rejected == 0 {
                    "Every row went in.".to_owned()
                } else {
                    format!(
                        "{} left out: save them to fix and import again.",
                        units::count(rejected, "row was", "rows were")
                    )
                }
            )
        } else {
            format!(
                "Checked inside a transaction that was rolled back, so nothing is written yet. {}",
                if rejected == 0 {
                    "Every row would go in.".to_owned()
                } else {
                    format!(
                        "Fix the file and check again, or import the {} good rows and save the {rejected} to a file.",
                        units::grouped(good)
                    )
                }
            )
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S6))
                    .child(stat(
                        if done { "INSERTED" } else { "WILL INSERT" },
                        report.inserted,
                        palette.ok,
                    ))
                    .child(stat(
                        if done { "UPDATED" } else { "WILL UPDATE" },
                        report.updated,
                        palette.work_text,
                    ))
                    .child(stat("REJECTED", rejected, palette.danger))
                    .child(div().flex_1().min_w_0().body().child(words)),
            )
            .children(
                (!report.rejected.is_empty()).then(|| Self::rejected_view(dialog, report, palette)),
            )
            .children(dialog.confirm.as_ref().filter(|_| !done).map(|field| {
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
            .child(self.report_buttons(dialog, done, good, rejected, palette, cx))
    }

    fn report_buttons(
        &self,
        dialog: &ImportDialog,
        done: bool,
        good: u64,
        rejected: u64,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let importing = matches!(dialog.step, Step::Importing { .. });
        let named = match (&dialog.confirm, &self.confirm) {
            (Some(field), Some(name)) => field.read(cx).text() == name.as_ref(),
            _ => true,
        };
        div()
            .flex()
            .justify_end()
            .gap(px(S2))
            .child(
                Button::new("import-close", if done { "Close" } else { "Back" })
                    .kind(ButtonKind::Secondary)
                    .render(palette)
                    .debug_selector(|| "import-close".to_owned())
                    .on_click(cx.listener(move |view, _, window, cx| {
                        if done {
                            view.close_import(window, cx);
                        } else if let Some(d) = view.import.as_mut() {
                            d.step = Step::Mapping;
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
                    .on_click(cx.listener(|view, _, _, cx| view.press_import(true, cx))),
                )
            })
    }

    /// Each rejected row: its line, column, value and the server's words;
    /// then how many more of each kind.
    fn rejected_view(
        dialog: &ImportDialog,
        report: &Report,
        palette: &Palette,
    ) -> impl IntoElement {
        let rows = report.rejected.iter().map(|r| {
            let (column, value) = rejected_value(dialog, r.line, r.column);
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
                    .child(div().w(px(60.)).child("Line"))
                    .child(div().w(px(120.)).child("Column"))
                    .child(div().w(px(160.)).child("Value"))
                    .child(div().flex_1().child("The server said")),
            )
            .children(rows)
            .children(more)
    }
}

/// The file column a rejection names (by its place among the plan's
/// columns) and the record's value there.
fn rejected_value(dialog: &ImportDialog, line: u32, column: Option<usize>) -> (String, String) {
    let planned = dialog
        .mappings
        .iter()
        .enumerate()
        .filter(|(_, m)| m.target.is_some() || dialog.into == Destination::New)
        .map(|(i, _)| i);
    let Some(file) = column.and_then(|c| planned.clone().nth(c)) else {
        return (String::new(), String::new());
    };
    let name = dialog
        .mappings
        .get(file)
        .map(|m| m.name.to_string())
        .unwrap_or_default();
    let value = dialog
        .records
        .binary_search_by_key(&line, |r| r.line)
        .ok()
        .and_then(|at| dialog.records.get(at))
        .and_then(|r| r.fields.get(file))
        .map_or_else(String::new, |v| {
            if v.is_empty() {
                "(empty)".to_owned()
            } else {
                v.to_string()
            }
        });
    (name, value)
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
                .w(px(60.))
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
                .child(format!("{} ({})", r.message, r.code)),
        )
}

/// "+ 32 more: 30 bad dates, 2 failed checks", for the rejections not
/// listed one by one.
fn more_words(report: &Report) -> Option<String> {
    let shown = u64::try_from(report.rejected.len()).unwrap_or(u64::MAX);
    let all = u64::try_from(report.lines.len()).unwrap_or(u64::MAX);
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

/// A cell that opens a menu, or (when it can't be changed) just says.
fn picker(
    id: (&'static str, usize),
    label: String,
    enabled: bool,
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
        .when(enabled, |d| {
            d.border_1()
                .border_color(rgb(palette.border))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(palette.hover)))
                .on_click(on_click)
        })
        .child(div().flex_1().min_w_0().mono().truncate().child(label))
        .when(enabled, |d| {
            d.child(crate::ui::icon(
                crate::assets::Icon::ChevronDown,
                crate::theme::size::ICON_SMALL,
                palette.muted,
            ))
        })
}

/// Each file column's table column, by place: for tests.
#[cfg(test)]
pub(super) fn targets(dialog: &ImportDialog) -> Vec<Option<usize>> {
    dialog.mappings.iter().map(|m| m.target).collect()
}

/// Why the dialog stopped, if it did: for tests.
#[cfg(test)]
pub(super) fn failure(dialog: &ImportDialog) -> Option<String> {
    match &dialog.step {
        Step::Failed(message) => Some(message.to_string()),
        _ => None,
    }
}

/// A check or an import has answered: for tests.
#[cfg(all(test, feature = "server-tests"))]
pub(super) const fn reported(dialog: &ImportDialog) -> bool {
    matches!(
        dialog.step,
        Step::Checked(_) | Step::Imported(_) | Step::Failed(_)
    )
}

/// What the last check or import counted: inserted, updated, rejected.
#[cfg(all(test, feature = "server-tests"))]
pub(super) fn counts(dialog: &ImportDialog) -> Option<(u64, u64, usize)> {
    match &dialog.step {
        Step::Checked(r) | Step::Imported(r) => Some((r.inserted, r.updated, r.lines.len())),
        _ => None,
    }
}

/// What the server said of each rejected record: for tests.
#[cfg(all(test, feature = "server-tests"))]
pub(super) fn said(dialog: &ImportDialog) -> Vec<String> {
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
    use super::{Mapping, check_words, column_name, mappings};
    use sequelizer_engine::import::{Kind, read};

    #[test]
    fn file_columns_are_matched_guessed_and_checked() {
        let file =
            read(b"code,discount,starts,notes\nSPRING10,10,2027-03-01,a\nEASTER5,5,31/03/2027,b\n")
                .unwrap();
        let found = mappings(&file, &["code", "percent_off", "starts_on", "channel"]);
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
        let words = |m: &Mapping, target| check_words(m, target);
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
    }
}
