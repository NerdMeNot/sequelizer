//! Export, for a query's rows: a file or the clipboard, as CSV, Excel or
//! JSON. Rows that are all here, none of their values cut, are written as
//! they are; otherwise the query is read again, whole, a part at a time,
//! so a large result never sits in memory. The file is written beside
//! its place under another name and moved there once complete: a failed
//! or stopped export leaves what was there before.

use std::io::{Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

use gpui::{
    App, ClipboardItem, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    KeyBinding, ParentElement, Render, SharedString, Stateful, Styled, Subscription, Task, Window,
    actions, div, prelude::*, px, rgb, rgba,
};
use sequelizer_engine::export::Kind as Holds;
use sequelizer_engine::rows_file::{Form, RowsFile, file_name};
use sequelizer_engine::xlsx::{End, Full, MOST_ROWS};

use super::table::{downloads, shown};
use crate::assets::Icon;
use crate::db::Connection;
use crate::field::{FieldEvent, TextField};
use crate::grid::ResultGrid;
use crate::theme::size::{PAGE, RADIUS, RADIUS_LARGE, S2, S3, S4, S6, TIGHT};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, popover_shadow, segmented};
use crate::units;

const CARD: f32 = 460.;
/// More text than this isn't put on the clipboard: a file holds it better.
const COPIED_MOST: usize = 16 * 1024 * 1024;

actions!(export_rows, [Close]);

const CONTEXT: &str = "ExportRows";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Close, Some(CONTEXT))]);
}

/// The forms offered, with a word on each.
const FORMS: [(Form, &str, &str); 3] = [
    (Form::Csv, "CSV", "Opens anywhere"),
    (Form::Excel, "Excel", ".xlsx"),
    (Form::Json, "JSON", "One object a row"),
];

/// The dialog was put away.
pub struct Closed;

enum Step {
    Choosing,
    /// The save panel is open, or the rows are on their way: how many so
    /// far.
    Working {
        rows: Option<u64>,
        _task: Task<()>,
    },
    Saved {
        path: PathBuf,
        rows: u64,
        /// Values too long for an Excel cell, cut to fit.
        cut: u64,
    },
    Copied(u64),
    Failed(SharedString),
}

pub struct ExportRows {
    results: Entity<ResultGrid>,
    /// Where the query is read again when its rows aren't all here.
    connection: Option<Connection>,
    columns: Box<[(Box<str>, Holds)]>,
    count: Option<u64>,
    form: Form,
    names: bool,
    name: Entity<TextField>,
    step: Step,
    focus: FocusHandle,
    _typed: Subscription,
}

impl EventEmitter<Closed> for ExportRows {}

impl Focusable for ExportRows {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

/// Rows on their way out: those here, or read again from the server.
enum Rows {
    Held(Vec<u8>, u64),
    Read(
        tokio::sync::mpsc::Receiver<crate::db::WholeRows>,
        Task<Result<u64, crate::db::Error>>,
    ),
}

fn full_words(full: Full) -> SharedString {
    match full {
        Full::Rows => format!(
            "Excel holds {} rows at most. Save it as CSV instead.",
            units::grouped(u64::from(MOST_ROWS))
        )
        .into(),
        Full::Bytes => "That is more than an Excel file can hold. Save it as CSV instead.".into(),
    }
}

/// A form rows may be written in, with a word on it.
pub(super) fn form_card(
    (name, word): (&'static str, &'static str),
    on: bool,
    palette: &Palette,
) -> Stateful<Div> {
    div()
        .id(name)
        .flex_1()
        .px(px(S3))
        .py(px(S2))
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(if on { palette.accent } else { palette.border }))
        .when(on, |card| card.bg(rgb(palette.dock)))
        .cursor_pointer()
        .when(!on, |card| card.hover(|s| s.bg(rgb(palette.hover))))
        .child(div().medium().child(name))
        .child(div().small().text_color(rgb(palette.muted)).child(word))
}

/// Where the file is written until it is complete: beside its place, so
/// moving it there is one step on the same disk.
fn unfinished(path: &Path) -> PathBuf {
    static MADE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    // Two written to one place at once each have their own.
    let nth = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    path.with_file_name(format!(".{name}.{}-{nth}.unfinished", std::process::id()))
}

/// A file being written, gone again unless it is finished.
pub(super) struct Written {
    file: std::fs::File,
    at: PathBuf,
    place: PathBuf,
    done: bool,
}

impl Written {
    pub(super) fn new(place: PathBuf) -> std::io::Result<Self> {
        let at = unfinished(&place);
        Ok(Self {
            file: std::fs::File::create(&at)?,
            at,
            place,
            done: false,
        })
    }

    pub(super) fn with(mut self, bytes: &[u8]) -> std::io::Result<Self> {
        self.file.write_all(bytes)?;
        Ok(self)
    }

    /// Writes how it ends and puts it in its place.
    pub(super) fn finish(mut self, end: Option<End>) -> std::io::Result<()> {
        if let Some(end) = end {
            self.file.write_all(&end.tail)?;
            self.file.seek(SeekFrom::Start(end.patch_at))?;
            self.file.write_all(&end.patch)?;
        }
        // On the disk before it takes the other's place: a power cut
        // leaves the old one or the new, never an empty one.
        self.file.sync_all()?;
        std::fs::rename(&self.at, &self.place)?;
        self.done = true;
        Ok(())
    }
}

/// Writes `bytes` to `place`, whole or not at all.
pub(super) fn write_whole(place: &Path, bytes: &[u8]) -> std::io::Result<()> {
    Written::new(place.to_path_buf())?.with(bytes)?.finish(None)
}

impl Drop for Written {
    fn drop(&mut self) {
        if !self.done {
            // Nothing more can be done about a file that won't go.
            std::fs::remove_file(&self.at).ok();
        }
    }
}

impl ExportRows {
    /// Asks how to take `results`' rows out; `title` is what they are
    /// called.
    pub fn new(
        results: Entity<ResultGrid>,
        title: &str,
        connection: Option<Connection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let grid = results.read(cx);
        let columns: Box<[(Box<str>, Holds)]> = grid
            .columns()
            .unwrap_or_default()
            .iter()
            // The file's own copies of the names.
            .map(|column| (column.name.clone(), sequelizer_engine::result::kind(column)))
            .collect();
        let count = grid.row_count();
        let form = Form::Csv;
        let name = cx.new(|cx| TextField::new(&file_name(title, form), cx));
        let typed = cx.subscribe_in(&name, window, |view, _, event, window, cx| match event {
            FieldEvent::Submit => view.save(window, cx),
            FieldEvent::Changed => cx.notify(),
        });
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self {
            results,
            connection,
            columns,
            count,
            form,
            names: true,
            name,
            step: Step::Choosing,
            focus,
            _typed: typed,
        }
    }

    /// Another form, and the name's ending with it.
    fn choose(&mut self, form: Form, cx: &mut Context<Self>) {
        let ending = format!(".{}", self.form.extension());
        self.form = form;
        self.step = Step::Choosing;
        self.name.update(cx, |name, cx| {
            if let Some(stem) = name.text().strip_suffix(&*ending) {
                let renamed = format!("{stem}.{}", form.extension());
                name.set_text(&renamed, cx);
            }
        });
        cx.notify();
    }

    /// The file's start and its rows, as `form`.
    fn rows(
        &self,
        form: Form,
        cx: &Context<Self>,
    ) -> Result<(RowsFile, Vec<u8>, Rows), SharedString> {
        let names = self.names && form.names_first();
        // The file's own copies of the names.
        let (mut file, start) =
            RowsFile::new(form, self.columns.clone(), names).map_err(full_words)?;
        let grid = self.results.read(cx);
        let rows = if let Some(held) = grid.held_whole() {
            let count = u64::try_from(held.len()).unwrap_or(u64::MAX);
            Rows::Held(file.rows(held.into_iter()).map_err(full_words)?, count)
        } else {
            let (Some(connection), Some(sql)) = (&self.connection, grid.asked()) else {
                return Err("The connection these rows came from is closed. Run it again.".into());
            };
            let (parts, read) = connection.read_whole(sql);
            Rows::Read(parts, cx.background_spawn(read))
        };
        Ok((file, start, rows))
    }

    fn fail(&mut self, why: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.step = Step::Failed(why.into());
        cx.notify();
    }

    fn so_far(&mut self, total: u64, cx: &mut Context<Self>) {
        if let Step::Working { rows, .. } = &mut self.step {
            *rows = Some(total);
            cx.notify();
        }
    }

    /// Asks where, then writes the file there.
    fn save(&mut self, window: &Window, cx: &mut Context<Self>) {
        if matches!(self.step, Step::Working { .. }) {
            return;
        }
        let typed = self.name.read(cx).text().trim();
        let suggested = if typed.is_empty() {
            file_name("", self.form)
        } else {
            typed.to_owned()
        };
        let asked = cx.prompt_for_new_path(&downloads(), Some(&suggested));
        let task = cx.spawn_in(window, async move |view, cx| {
            let answer = asked.await;
            view.update(cx, |view, cx| match answer {
                Ok(Ok(Some(path))) => view.write(path, cx),
                Ok(Ok(None)) | Err(_) => {
                    view.step = Step::Choosing;
                    cx.notify();
                }
                Ok(Err(error)) => view.fail(format!("The save panel failed: {error}"), cx),
            })
            // The dialog was closed meanwhile.
            .ok();
        });
        self.step = Step::Working {
            rows: None,
            _task: task,
        };
        cx.notify();
    }

    /// Writes every row to `path`.
    pub fn write(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let (file, start, rows) = match self.rows(self.form, cx) {
            Ok(made) => made,
            Err(why) => return self.fail(why, cx),
        };
        let task = cx.spawn(async move |view, cx| {
            let place = path.clone();
            let written = write_all(
                place,
                file,
                start,
                rows,
                async |total, cx| {
                    // The dialog was closed meanwhile: the task ends with it.
                    view.update(cx, |view, cx| view.so_far(total, cx)).ok();
                },
                cx,
            )
            .await;
            view.update(cx, |view, cx| match written {
                Ok((rows, cut)) => {
                    view.step = Step::Saved { path, rows, cut };
                    cx.notify();
                }
                Err(why) => view.fail(why, cx),
            })
            .ok();
        });
        self.step = Step::Working {
            rows: Some(0),
            _task: task,
        };
        cx.notify();
    }

    /// Puts the rows on the clipboard: as cells to paste into a
    /// spreadsheet, or as JSON.
    fn copy(&mut self, cx: &mut Context<Self>) {
        let form = match self.form {
            Form::Json => Form::Json,
            _ => Form::Pasted,
        };
        let (mut file, start, rows) = match self.rows(form, cx) {
            Ok(made) => made,
            Err(why) => return self.fail(why, cx),
        };
        let task = cx.spawn(async move |view, cx| {
            let copied: Result<(Vec<u8>, u64), SharedString> = async {
                match rows {
                    Rows::Held(bytes, count) => Ok(([start, bytes].concat(), count)),
                    Rows::Read(mut parts, read) => {
                        let mut all = start;
                        while let Some(part) = parts.recv().await {
                            all.extend(file.rows(part.rows()).map_err(full_words)?);
                            if all.len() > COPIED_MOST {
                                return Err("That is too much to copy. Save it instead.".into());
                            }
                        }
                        let count = read.await.map_err(|error| error.to_string())?;
                        Ok((all, count))
                    }
                }
            }
            .await;
            view.update(cx, |view, cx| match copied {
                Ok((bytes, count)) => {
                    // Made of strings, so it is one.
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    view.step = Step::Copied(count);
                    cx.notify();
                }
                Err(why) => view.fail(why, cx),
            })
            // The dialog was closed meanwhile.
            .ok();
        });
        self.step = Step::Working {
            rows: None,
            _task: task,
        };
        cx.notify();
    }

    /// Stops what is under way: its file goes with its task.
    fn stop(&mut self, cx: &mut Context<Self>) {
        self.step = Step::Choosing;
        cx.notify();
    }

    #[cfg(all(test, feature = "server-tests"))]
    pub const fn is_settled(&self) -> bool {
        !matches!(self.step, Step::Working { .. })
    }

    #[cfg(all(test, feature = "server-tests"))]
    pub fn failed(&self) -> Option<&str> {
        match &self.step {
            Step::Failed(why) => Some(why),
            _ => None,
        }
    }

    fn forms(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .gap(px(S2))
            .children(FORMS.iter().map(|&(form, name, word)| {
                form_card((name, word), form == self.form, palette)
                    .debug_selector(move || format!("export-{}", form.extension()))
                    .on_click(cx.listener(move |view, _, _, cx| view.choose(form, cx)))
            }))
    }

    /// Whether the names go first, with a few of them.
    fn names_row(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let some: Vec<&str> = self
            .columns
            .iter()
            .take(6)
            .map(|(name, _)| &**name)
            .collect();
        let more = if self.columns.len() > some.len() {
            "…"
        } else {
            ""
        };
        div()
            .flex()
            .items_center()
            .gap(px(S4))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child("Names in the first row")
                    .child(
                        div()
                            .small()
                            .truncate()
                            .text_color(rgb(palette.muted))
                            .child(format!("{}{more}", some.join(", "))),
                    ),
            )
            .child(segmented(
                palette,
                "export-names",
                [(true, "On", None), (false, "Off", None)],
                self.names,
                cx,
                |view, names, _, cx| {
                    view.names = names;
                    cx.notify();
                },
            ))
    }

    /// How it goes, or went. Its line is always there, so nothing moves.
    fn state(&self, palette: &Palette) -> impl IntoElement {
        let (words, ink): (SharedString, u32) = match &self.step {
            Step::Choosing if self.count.is_none() => (
                "Reads the query again to the end, every value whole.".into(),
                palette.muted,
            ),
            Step::Choosing | Step::Working { rows: None, .. } => ("".into(), palette.muted),
            Step::Working { rows: Some(n), .. } => (
                format!("Writing… {}", units::count(*n, "row", "rows")).into(),
                palette.muted,
            ),
            Step::Saved { path, rows, cut } => {
                let cut = match cut {
                    0 => String::new(),
                    n => format!(
                        " {} longer than an Excel cell holds, cut.",
                        units::count(*n, "value", "values")
                    ),
                };
                (
                    format!(
                        "{} in {}.{cut}",
                        units::count(*rows, "row", "rows"),
                        shown(path)
                    )
                    .into(),
                    palette.ok,
                )
            }
            Step::Copied(rows) => (
                format!("Copied {}.", units::count(*rows, "row", "rows")).into(),
                palette.ok,
            ),
            // A shared string: a cheap reference.
            Step::Failed(why) => (why.clone(), palette.danger),
        };
        div()
            .debug_selector(|| "export-state".to_owned())
            .min_h(px(S4))
            .small()
            .tabular()
            .text_color(rgb(ink))
            .child(words)
    }

    fn buttons(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let working = matches!(self.step, Step::Working { .. });
        let done = matches!(self.step, Step::Saved { .. } | Step::Copied(_));
        let main = match &self.step {
            Step::Working { .. } => Button::new("export-stop", "Stop")
                .kind(Kind::Secondary)
                .icon(Icon::Stop)
                .render(palette)
                .on_click(cx.listener(|view, _, _, cx| view.stop(cx))),
            Step::Saved { path, .. } => {
                // The click's own copy.
                let path = path.clone();
                Button::new("export-reveal", "Show in Finder")
                    .kind(Kind::Primary)
                    .render(palette)
                    .on_click(cx.listener(move |_, _, _, cx| cx.reveal_path(&path)))
            }
            _ => Button::new("export-save", "Save…")
                .kind(Kind::Primary)
                .icon(Icon::Download)
                .render(palette)
                .on_click(cx.listener(|view, _, window, cx| view.save(window, cx))),
        };
        div()
            .flex()
            .items_center()
            .gap(px(S2))
            .child(
                Button::new("export-copy", "Copy instead")
                    .kind(Kind::Quiet)
                    .icon(Icon::Copy)
                    .disabled(working)
                    .render(palette)
                    .debug_selector(|| "export-copy".to_owned())
                    .on_click(cx.listener(|view, _, _, cx| view.copy(cx))),
            )
            .child(div().flex_1())
            .child(
                Button::new("export-cancel", if done { "Done" } else { "Cancel" })
                    .kind(Kind::Quiet)
                    .render(palette)
                    .debug_selector(|| "export-cancel".to_owned())
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
            )
            .child(main)
    }
}

/// Writes the rows to `place` as they come, telling how many so far; how
/// many there were, and how many values were cut to fit.
async fn write_all(
    place: PathBuf,
    mut file: RowsFile,
    start: Vec<u8>,
    rows: Rows,
    so_far: impl AsyncFn(u64, &mut gpui::AsyncApp),
    cx: &mut gpui::AsyncApp,
) -> Result<(u64, u64), SharedString> {
    let failed =
        |error: std::io::Error| SharedString::from(format!("Writing the file failed: {error}"));
    let mut written = cx
        .background_spawn(async move { Written::new(place)?.with(&start) })
        .await
        .map_err(failed)?;
    let total = match rows {
        Rows::Held(bytes, count) => {
            written = cx
                .background_spawn(async move { written.with(&bytes) })
                .await
                .map_err(failed)?;
            count
        }
        Rows::Read(mut parts, read) => {
            let mut total = 0;
            while let Some(part) = parts.recv().await {
                total += u64::try_from(part.len()).unwrap_or_default();
                // Made and written off the UI thread; the file and what it
                // is made with come back for the next part.
                let (made, kept) = cx
                    .background_spawn(async move {
                        let made = file
                            .rows(part.rows())
                            .map_err(full_words)
                            .and_then(|bytes| {
                                written.with(&bytes).map_err(|error| {
                                    format!("Writing the file failed: {error}").into()
                                })
                            });
                        (made, file)
                    })
                    .await;
                written = made?;
                file = kept;
                so_far(total, cx).await;
            }
            read.await
                .map_err(|error| SharedString::from(error.to_string()))?
        }
    };
    let cut = cx
        .background_spawn(async move {
            let end = file.end();
            let cut = end.as_ref().map_or(0, |end| end.cut);
            written.finish(end).map(|()| cut)
        })
        .await
        .map_err(failed)?;
    Ok((total, cut))
}

impl Render for ExportRows {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let title = self.count.map_or_else(
            || "Export every row".to_owned(),
            |n| format!("Export {}", units::count(n, "row", "rows")),
        );
        let card = div()
            .debug_selector(|| "export-rows".to_owned())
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
            .child(div().title().child(title))
            .child(self.forms(palette, cx))
            // In JSON each value has its name beside it: nothing to choose.
            .child(
                div()
                    .when(!self.form.names_first(), Styled::invisible)
                    .child(self.names_row(palette, cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(TIGHT))
                    .child(div().small().medium().child("Save as"))
                    // An entity handle is a cheap reference.
                    .child(self.name.clone()),
            )
            .child(self.state(palette))
            .child(self.buttons(palette, cx));
        div()
            .id("export-rows")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(Closed)))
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
