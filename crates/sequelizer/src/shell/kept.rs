//! Where a query tab is kept, once a person says so: in the Saved list, or
//! in a file of their own. One or the other, never both: ⌘S writes it back
//! there, a dot on the tab says it was changed since, and closing it then
//! asks. A file that something else changed is never written over unasked,
//! and one not changed here follows the disk.

use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, Context, Div, Focusable as _, IntoElement as _, ParentElement as _, PromptButton,
    PromptLevel, SharedString, StatefulInteractiveElement as _, Styled as _, Window, anchored,
    deferred, div, prelude::*, px,
};

use super::export_rows::Written;
use super::saved::{SaveSheet, SheetEvent};
use super::table::downloads;
use super::{OpenFile, QueryTab, SaveSql, SaveSqlAs, SaveToFile, Shell};
use crate::theme::Palette;
use crate::theme::size::S1;
use crate::ui::{backdrop, menu_panel, menu_row, menu_rule};

/// The largest file opened as a query: the editor holds all of it.
const LARGEST: u64 = 8 * 1024 * 1024;

/// Where a query tab is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Home {
    /// The Saved list, by its id there.
    List(i64),
    File(PathBuf),
}

/// A query tab that is kept, and how it was when it last was.
#[derive(Debug, Clone)]
pub(super) struct Kept {
    pub home: Home,
    /// The [`mark`] of its text as it is kept.
    pub mark: i64,
    /// Changed here since.
    pub changed: bool,
}

/// What tells one text from another, the same in every build: it is
/// written down with the window's tabs. FNV-1a.
pub(super) fn mark(text: &str) -> i64 {
    text.bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        })
        .cast_signed()
}

/// What the window is in the middle of keeping.
#[derive(Debug, Default)]
pub(super) struct Saving {
    /// The run bar's Save menu is open.
    pub menu: bool,
    /// The tab, by its number, that closes once it is kept.
    then_close: Option<u32>,
    /// The tab being written to its file, and whether it was saved again
    /// meanwhile: the second write waits for what the first leaves there.
    writing: Option<(u32, bool)>,
}

/// A file's text as the editor holds it, and how the file writes it.
#[derive(Debug, Default, PartialEq, Eq)]
struct OnDisk {
    text: String,
    /// Its lines end as Windows ends them.
    crlf: bool,
    /// It starts with a byte order mark.
    bom: bool,
}

impl OnDisk {
    fn of(raw: &str) -> Self {
        let bare = raw.strip_prefix('\u{feff}');
        Self {
            text: bare
                .unwrap_or(raw)
                .replace("\r\n", "\n")
                .replace('\r', "\n"),
            crlf: raw.contains("\r\n"),
            bom: bare.is_some(),
        }
    }

    /// `text` written as this file writes.
    fn written(&self, text: &str) -> String {
        let start = if self.bom { "\u{feff}" } else { "" };
        if self.crlf {
            format!("{start}{}", text.replace('\n', "\r\n"))
        } else {
            format!("{start}{text}")
        }
    }
}

/// How writing a file ended.
#[derive(Debug, PartialEq, Eq)]
enum Wrote {
    Done,
    /// Something else changed it meanwhile: nothing was written.
    ChangedThere,
}

/// The file at `path`; `None` where there is none. Blocking.
fn read(path: &Path) -> Result<Option<OnDisk>, String> {
    let about = match std::fs::metadata(path) {
        Ok(about) => about,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    if !about.is_file() {
        return Err("It isn\u{2019}t a file.".to_owned());
    }
    if about.len() > LARGEST {
        return Err("It is larger than 8 MB, too large to open as a query.".to_owned());
    }
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    let raw = String::from_utf8(bytes).map_err(|_| "It isn\u{2019}t text in UTF-8.".to_owned())?;
    Ok(Some(OnDisk::of(&raw)))
}

/// Writes `text` to `path`, whole or not at all, its lines ending as the
/// file's did. With `held`, only over what the tab last saw there.
/// Blocking.
fn write(path: &Path, text: &str, held: Option<i64>) -> Result<Wrote, String> {
    let there = match held {
        Some(held) => {
            let there = read(path)?;
            if let Some(there) = &there
                && mark(&there.text) != held
                && there.text != text
            {
                return Ok(Wrote::ChangedThere);
            }
            there
        }
        // Being replaced: what can't be read as text doesn't matter.
        None => read(path).unwrap_or_default(),
    };
    // Through a link, to the file it names: the link stays.
    let place = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let rights = std::fs::metadata(&place).ok().map(|at| at.permissions());
    if rights.as_ref().is_some_and(std::fs::Permissions::readonly) {
        return Err("The file is read-only.".to_owned());
    }
    let bytes = there.unwrap_or_default().written(text);
    let done = || {
        Written::new(place.clone())? // kept to set its rights after
            .with(bytes.as_bytes())?
            .finish(None)?;
        rights.map_or(Ok(()), |rights| std::fs::set_permissions(&place, rights))
    };
    done().map_err(|error: std::io::Error| error.to_string())?;
    Ok(Wrote::Done)
}

fn is_sql(path: &Path) -> bool {
    path.extension()
        .is_some_and(|end| end.eq_ignore_ascii_case("sql"))
}

/// What a file is called.
fn called(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// The name a tab's file is offered: `flights, airlines.sql`.
fn offered(name: &str) -> String {
    let plain: String = name
        .strip_suffix(".sql")
        .unwrap_or(name)
        .chars()
        .map(|c| {
            if matches!(c, '/' | ':' | '\\') || c.is_control() {
                ' '
            } else {
                c
            }
        })
        .take(80)
        .collect();
    let plain = plain.trim().trim_start_matches('.');
    format!("{}.sql", if plain.is_empty() { "Query" } else { plain })
}

impl QueryTab {
    /// The saved SQL it holds, by its id in the Saved list.
    pub(super) fn listed(&self) -> Option<i64> {
        match self.kept.as_ref()?.home {
            Home::List(id) => Some(id),
            Home::File(_) => None,
        }
    }

    /// The file it is.
    pub(super) fn file(&self) -> Option<&Path> {
        match &self.kept.as_ref()?.home {
            Home::File(path) => Some(path),
            Home::List(_) => None,
        }
    }

    /// Whether it holds what isn't kept yet where it is kept.
    pub(super) fn is_changed(&self) -> bool {
        self.kept.as_ref().is_some_and(|kept| kept.changed)
    }

    /// Whether its text is still as it is kept, after an edit.
    pub(super) fn hold_against_kept(&mut self, text: &str) {
        if let Some(kept) = &mut self.kept {
            kept.changed = mark(text) != kept.mark;
        }
    }

    /// Nothing was ever done in it.
    fn is_untouched(&self, cx: &gpui::App) -> bool {
        self.object.is_none()
            && self.waiting.is_none()
            && self.kept.is_none()
            && self.title.is_none()
            && self.reads.is_none()
            && self.running.is_none()
            && self.last.is_none()
            && self.made_for.is_none()
            && self.editor.read(cx).text().is_empty()
    }
}

impl Shell {
    /// ⌘S: writes the tab in front back where it is kept, asking for a name
    /// the first time; ⇧⌘S (`anew`) keeps it under another.
    pub(super) fn save_tab(&mut self, anew: bool, window: &mut Window, cx: &mut Context<Self>) {
        // A table's or object's tab has no SQL of its own to save.
        if let Some(number) = self
            .active_tab()
            .filter(|tab| tab.object.is_none() && tab.waiting.is_none())
            .map(|tab| tab.number)
        {
            self.save(number, anew, window, cx);
        }
    }

    fn save(&mut self, number: u32, anew: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tab_index(number).and_then(|at| self.tabs.get(at)) else {
            return;
        };
        match tab.kept.as_ref().map(|kept| (&kept.home, kept.mark)) {
            Some((Home::File(_), _)) if anew => self.save_to_file(number, window, cx),
            Some((Home::File(path), held)) => {
                if let Some((_, again)) = self.saving.writing.as_mut().filter(|w| w.0 == number) {
                    *again = true;
                    return;
                }
                let path = path.clone(); // the writing keeps its own
                self.write_file(number, path, Some(held), window, cx);
            }
            Some((Home::List(_), _)) if !anew => {
                let (name, sql) = (tab.name(), tab.editor.read(cx).text().to_owned());
                self.saved_sql
                    .update(cx, |list, cx| list.save(number, &name, &sql, cx));
            }
            _ => self.name_it(number, window, cx),
        }
    }

    /// Asks what to call the tab in the Saved list.
    pub(super) fn name_it(&mut self, number: u32, window: &mut Window, cx: &mut Context<Self>) {
        if !self.saved_sql.read(cx).is_ready() {
            return;
        }
        let Some(tab) = self.tab_index(number).and_then(|at| self.tabs.get(at)) else {
            return;
        };
        let suggested = tab.title.as_ref().or(tab.reads.as_ref());
        let suggested = suggested.map_or("", |name| name.strip_suffix(".sql").unwrap_or(name));
        let list = self.saved_sql.downgrade();
        let taken = move |name: &str, cx: &gpui::App| {
            list.upgrade()
                .is_some_and(|list| list.read(cx).has_name(name))
        };
        let sheet = cx.new(|cx| SaveSheet::new(number, suggested, taken, window, cx));
        let events = cx.subscribe_in(
            &sheet,
            window,
            |shell, _, event: &SheetEvent, window, cx| {
                if let SheetEvent::Save { number, name } = event
                    && let Some(tab) = shell.tabs.iter().find(|t| t.number == *number)
                {
                    let sql: Box<str> = tab.editor.read(cx).text().into();
                    shell
                        .saved_sql
                        .update(cx, |list, cx| list.save(*number, name, &sql, cx));
                } else {
                    shell.saving.then_close = None;
                }
                shell.sheet = None;
                let active = shell.active;
                shell.show_tab(active, window, cx);
            },
        );
        self.sheet = Some((sheet, events));
        cx.notify();
    }

    /// Asks for the file to keep tab `number` in.
    pub(super) fn save_to_file(&self, number: u32, window: &Window, cx: &Context<Self>) {
        let Some(tab) = self.tab_index(number).and_then(|at| self.tabs.get(at)) else {
            return;
        };
        // Beside its own file, else beside another that is open.
        let folder = tab
            .file()
            .or_else(|| self.tabs.iter().find_map(QueryTab::file))
            .and_then(Path::parent)
            .map_or_else(downloads, Path::to_owned);
        let asked = cx.prompt_for_new_path(&folder, Some(&offered(&tab.name())));
        cx.spawn_in(window, async move |shell, cx| {
            let asked = asked.await;
            shell
                .update_in(cx, |shell, window, cx| match asked {
                    Ok(Ok(Some(path))) => shell.write_file(number, path, None, window, cx),
                    Ok(Err(error)) => {
                        shell.not_kept("the file", &error.to_string(), window, cx);
                    }
                    // Cancelled.
                    Ok(Ok(None)) | Err(_) => shell.saving.then_close = None,
                })
                // The window closed meanwhile.
                .ok();
        })
        .detach();
    }

    /// Writes tab `number` to `path`, off this thread. `held`: what was
    /// there when it was last seen, or `None` to replace whatever is.
    fn write_file(
        &mut self,
        number: u32,
        path: PathBuf,
        held: Option<i64>,
        window: &Window,
        cx: &Context<Self>,
    ) {
        let Some(tab) = self.tab_index(number).and_then(|at| self.tabs.get(at)) else {
            return;
        };
        let text: Box<str> = tab.editor.read(cx).text().into(); // written elsewhere
        self.saving.writing = Some((number, false));
        let writing = cx.background_spawn(async move {
            let wrote = write(&path, &text, held);
            (wrote, mark(&text), path)
        });
        cx.spawn_in(window, async move |shell, cx| {
            let (wrote, mark, path) = writing.await;
            shell
                .update_in(cx, |shell, window, cx| {
                    let written = shell.saving.writing.take_if(|w| w.0 == number);
                    match wrote {
                        Ok(Wrote::Done) => {
                            let name = called(&path).into();
                            shell.is_kept(number, Home::File(path), mark, name, window, cx);
                            if written.is_some_and(|(_, again)| again) {
                                shell.save(number, false, window, cx);
                            }
                        }
                        Ok(Wrote::ChangedThere) => Self::ask_over(number, path, window, cx),
                        Err(why) => shell.not_kept(&called(&path), &why, window, cx),
                    }
                })
                // The window closed meanwhile: it was written all the same.
                .ok();
        })
        .detach();
    }

    /// Something else changed the file since it was read here.
    fn ask_over(number: u32, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!(
                "\u{201c}{}\u{201d} was changed somewhere else",
                called(&path)
            ),
            Some(
                "It isn\u{2019}t as it was when it was last read here. Replacing it loses \
                 what was changed there.",
            ),
            &["Save as Another File…", "Replace It", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |shell, cx| {
            let answer = answer.await;
            shell
                .update_in(cx, |shell, window, cx| match answer {
                    Ok(0) => shell.save_to_file(number, window, cx),
                    Ok(1) => shell.write_file(number, path, None, window, cx),
                    _ => shell.saving.then_close = None,
                })
                // The window closed meanwhile.
                .ok();
        })
        .detach();
    }

    /// Tab `number` is kept at `home`, its text as `mark` says.
    pub(super) fn is_kept(
        &mut self,
        number: u32,
        home: Home,
        mark: i64,
        name: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let closes = self.saving.then_close.take_if(|n| *n == number).is_some();
        let Some(at) = self.tab_index(number) else {
            return;
        };
        if let Some(tab) = self.tabs.get_mut(at) {
            tab.kept = Some(Kept {
                home,
                mark,
                changed: false,
            });
            // Typed in while it was being written.
            tab.hold_against_kept(tab.editor.clone().read(cx).text());
            tab.title = Some(name);
            tab.preview = false;
            if closes && !tab.is_changed() {
                self.close_tab(at, window, cx);
                return;
            }
        }
        // An answer's button says the new name.
        self.note_tabs(cx);
        cx.notify();
    }

    /// Says why it couldn't be kept as `name`.
    pub(super) fn not_kept(
        &mut self,
        name: &str,
        why: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.saving.then_close = None;
        say(
            &format!("Couldn\u{2019}t save \u{201c}{name}\u{201d}"),
            &format!("{why}\n\nThe SQL is still in its tab."),
            window,
            cx,
        );
    }

    /// Closes the tab at `index` as a person asks: one changed since it was
    /// kept says so first.
    pub(super) fn ask_close(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.ask_about_rows(index, window, cx) {
            return;
        }
        let Some(tab) = self.tabs.get(index).filter(|tab| tab.is_changed()) else {
            self.close_tab(index, window, cx);
            return;
        };
        let number = tab.number;
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Save the changes to \u{201c}{}\u{201d}?", tab.name()),
            Some("They are lost if you don\u{2019}t."),
            &["Save", "Don\u{2019}t Save", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |shell, cx| {
            let answer = answer.await;
            shell
                .update_in(cx, |shell, window, cx| match answer {
                    Ok(0) => {
                        shell.saving.then_close = Some(number);
                        shell.save(number, false, window, cx);
                    }
                    Ok(1) => {
                        if let Some(at) = shell.tab_index(number) {
                            shell.close_tab(at, window, cx);
                        }
                    }
                    _ => {}
                })
                // The window closed meanwhile.
                .ok();
        })
        .detach();
    }

    /// ⇧⌘O: asks for the files to open, each in a tab, unrun.
    pub(super) fn choose_sql(window: &Window, cx: &Context<Self>) {
        let asked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Open".into()),
        });
        cx.spawn_in(window, async move |shell, cx| {
            if let Ok(Ok(Some(paths))) = asked.await {
                shell
                    .update_in(cx, |_, window, cx| {
                        Self::open_files(paths, Vec::new(), window, cx);
                    })
                    // The window closed meanwhile.
                    .ok();
            }
        })
        .detach();
    }

    /// Files dropped on the window: those of SQL are opened.
    pub(super) fn files_dropped(paths: &[PathBuf], window: &Window, cx: &Context<Self>) {
        let (sql, others): (Vec<_>, Vec<_>) = paths.iter().cloned().partition(|p| is_sql(p));
        let others = others
            .iter()
            .map(|path| {
                format!(
                    "{}: only .sql files open here. A CSV is imported from a table\u{2019}s Data.",
                    called(path)
                )
            })
            .collect();
        Self::open_files(sql, others, window, cx);
    }

    /// Opens each of `paths` in a tab, or shows the one it is open in, then
    /// says what couldn't be, `failed` before it.
    fn open_files(paths: Vec<PathBuf>, failed: Vec<String>, window: &Window, cx: &Context<Self>) {
        let reading = cx.background_spawn(async move {
            let each = paths.into_iter().map(|path| (read(&path), path));
            each.collect::<Vec<_>>()
        });
        cx.spawn_in(window, async move |shell, cx| {
            let read = reading.await;
            shell
                .update_in(cx, |shell, window, cx| {
                    shell.files_read(read, failed, window, cx);
                })
                // The window closed meanwhile.
                .ok();
        })
        .detach();
    }

    fn files_read(
        &mut self,
        read: Vec<(Result<Option<OnDisk>, String>, PathBuf)>,
        mut failed: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A blank query in front gives its place to what is opened.
        let blank = self
            .active_tab()
            .filter(|tab| tab.is_untouched(cx))
            .map(|tab| tab.number);
        let before = self.tabs.len();
        for (found, path) in read {
            if let Some(at) = self.tabs.iter().position(|t| t.file() == Some(&*path)) {
                self.show_tab(at, window, cx);
                continue;
            }
            match found {
                Ok(Some(file)) => {
                    self.new_tab(&file.text, window, cx);
                    if let Some(tab) = self.tabs.last_mut() {
                        tab.title = Some(called(&path).into());
                        tab.kept = Some(Kept {
                            home: Home::File(path),
                            mark: mark(&file.text),
                            changed: false,
                        });
                    }
                }
                Ok(None) => failed.push(format!("{}: it isn\u{2019}t there.", called(&path))),
                Err(why) => failed.push(format!("{}: {why}", called(&path))),
            }
        }
        if self.tabs.len() > before
            && let Some(at) = blank.and_then(|number| self.tab_index(number))
        {
            self.close_tab(at, window, cx);
        }
        self.note_tabs(cx);
        cx.notify();
        if !failed.is_empty() {
            say("Couldn\u{2019}t open that", &failed.join("\n"), window, cx);
        }
    }

    /// Reads the files open here again, as the window comes back in front:
    /// one changed elsewhere and not here is shown as it is now.
    pub(super) fn read_files_again(&self, cx: &Context<Self>) {
        let files: Vec<(u32, i64, PathBuf)> = self
            .tabs
            .iter()
            .filter(|tab| !tab.is_changed())
            .filter_map(|tab| {
                let held = tab.kept.as_ref()?.mark;
                // The reading keeps its own path.
                Some((tab.number, held, tab.file()?.to_owned()))
            })
            .collect();
        if files.is_empty() {
            return;
        }
        let reading = cx.background_spawn(async move {
            let each = files.into_iter().filter_map(|(number, held, path)| {
                // Gone or unreadable: the tab keeps what it has, and saving
                // says why it can't be written.
                let found = read(&path).ok()??;
                let now = mark(&found.text);
                (now != held).then_some((number, held, now, found.text))
            });
            each.collect::<Vec<_>>()
        });
        cx.spawn(async move |shell, cx| {
            let changed = reading.await;
            shell
                .update(cx, |shell, cx| {
                    for (number, held, now, text) in changed {
                        shell.follow_file(number, (held, now), &text, cx);
                    }
                })
                // The window closed meanwhile.
                .ok();
        })
        .detach();
    }

    fn follow_file(
        &mut self,
        number: u32,
        (held, now): (i64, i64),
        text: &str,
        cx: &mut Context<Self>,
    ) {
        let tab = self.tabs.iter_mut().find(|tab| tab.number == number);
        let Some(tab) = tab.filter(|tab| !tab.is_changed()) else {
            return;
        };
        let Some(kept) = tab.kept.as_mut().filter(|kept| kept.mark == held) else {
            return;
        };
        kept.mark = now;
        tab.editor.update(cx, |editor, cx| {
            let cursor = editor.cursor_offset();
            editor.replace_all(text, cx);
            editor.go_to(cursor, cx);
        });
        let editor = tab.editor.clone(); // a cheap handle, read beside the tab
        tab.hold_against_question(editor.read(cx));
        self.note_tabs(cx);
        cx.notify();
    }

    /// What the window answers for saving and opening, and what lies under
    /// the Save menu while it is open.
    pub(super) fn saving_actions(&self, root: Div, window: &Window, cx: &Context<Self>) -> Div {
        root.on_action(cx.listener(|shell, _: &SaveSql, window, cx| {
            shell.save_tab(false, window, cx);
        }))
        .on_action(cx.listener(|shell, _: &SaveSqlAs, window, cx| {
            shell.save_tab(true, window, cx);
        }))
        .on_action(cx.listener(|shell, _: &SaveToFile, window, cx| {
            if let Some(tab) = shell.active_tab().filter(|tab| tab.object.is_none()) {
                shell.save_to_file(tab.number, window, cx);
            }
        }))
        .on_action(cx.listener(|_, _: &OpenFile, window, cx| {
            Self::choose_sql(window, cx);
        }))
        .on_drop(cx.listener(|_, held: &gpui::ExternalPaths, window, cx| {
            Self::files_dropped(held.paths(), window, cx);
        }))
        .when(self.saving.menu, |d| {
            d.child(backdrop(window, cx, |shell, cx| {
                shell.saving.menu = false;
                cx.notify();
            }))
        })
    }

    /// The Save menu is done with: the keyboard goes back to the editor.
    fn close_save_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.saving.menu = false;
        if let Some(tab) = self.active_tab() {
            tab.editor.read(cx).focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    /// What Save offers for the tab in front, under its button.
    pub(super) fn save_menu(tab: &QueryTab, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let number = tab.number;
        let name = tab.name();
        let short = if name.chars().count() <= 28 {
            name
        } else {
            "where it is kept".into()
        };
        let (keep, anew) = match tab.kept.as_ref().map(|kept| &kept.home) {
            None => ("Save this tab…".to_owned(), None),
            Some(Home::List(_)) => (format!("Save {short}"), Some("Save under a new name…")),
            Some(Home::File(_)) => (format!("Save {short}"), Some("Save to another file…")),
        };
        let is_file = tab.file().is_some();
        let row = |id: &'static str, label: SharedString, keys| {
            menu_row(id, label, keys, true, palette).debug_selector(move || id.to_owned())
        };
        let panel = menu_panel(palette)
            .id("save-menu-panel")
            .occlude()
            .child(
                row("save-tab", keep.into(), Some("⌘S")).on_click(cx.listener(
                    move |shell, _, window, cx| {
                        shell.close_save_menu(window, cx);
                        shell.save(number, false, window, cx);
                    },
                )),
            )
            .children(anew.map(|label| {
                row("save-tab-anew", label.into(), Some("⇧⌘S")).on_click(cx.listener(
                    move |shell, _, window, cx| {
                        shell.close_save_menu(window, cx);
                        shell.save(number, true, window, cx);
                    },
                ))
            }))
            .child(if is_file {
                row("save-to-list", "Keep in Saved instead…".into(), None).on_click(cx.listener(
                    move |shell, _, window, cx| {
                        shell.close_save_menu(window, cx);
                        shell.name_it(number, window, cx);
                    },
                ))
            } else {
                row("save-to-file", "Save to a file…".into(), None).on_click(cx.listener(
                    move |shell, _, window, cx| {
                        shell.close_save_menu(window, cx);
                        shell.save_to_file(number, window, cx);
                    },
                ))
            })
            .when(tab.question.is_none(), |panel| {
                panel.child(menu_rule(palette)).child(
                    row("save-question", "Save as question…".into(), None).on_click(cx.listener(
                        |shell, _, window, cx| {
                            shell.close_save_menu(window, cx);
                            shell.save_or_show_question(window, cx);
                        },
                    )),
                )
            });
        div()
            .absolute()
            .top_full()
            .right_0()
            .mt(px(S1))
            .child(
                deferred(anchored().anchor(gpui::Anchor::TopRight).child(panel)).with_priority(1),
            )
            .into_any_element()
    }
}

/// Says something that only wants an OK.
pub(super) fn say(title: &str, detail: &str, window: &mut Window, cx: &mut Context<Shell>) {
    let answer = window.prompt(
        PromptLevel::Critical,
        title,
        Some(detail),
        // As the Mac writes it; GPUI's own "ok" reads "Ok".
        &[PromptButton::Ok("OK".into())],
        cx,
    );
    // Only an OK to wait for.
    cx.background_spawn(answer).detach();
}

#[cfg(test)]
mod tests {
    use super::{LARGEST, OnDisk, Wrote, is_sql, mark, offered, read, write};

    fn folder(name: &str) -> std::path::PathBuf {
        let folder = std::env::temp_dir().join(format!("sqz-kept-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn a_file_keeps_its_line_endings_its_mark_and_its_rights() {
        use std::os::unix::fs::PermissionsExt as _;

        let folder = folder("endings");
        let path = folder.join("a.sql");
        std::fs::write(&path, "\u{feff}SELECT 1;\r\nSELECT 2;\r\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        let link = folder.join("link.sql");
        std::os::unix::fs::symlink(&path, &link).unwrap();

        let found = read(&link).unwrap().unwrap();
        assert_eq!(found.text, "SELECT 1;\nSELECT 2;\n");
        let wrote = write(&link, "SELECT 'é';\n", Some(mark(&found.text)));
        assert_eq!(wrote, Ok(Wrote::Done));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "\u{feff}SELECT 'é';\r\n"
        );
        assert!(link.is_symlink(), "the link stays a link");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);
        // Nothing unfinished is left beside it.
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_file_changed_elsewhere_is_never_written_over_unasked() {
        let folder = folder("changed");
        let path = folder.join("a.sql");
        let held = Some(mark("one"));
        // Gone, or never there: written.
        assert_eq!(write(&path, "one", held), Ok(Wrote::Done));
        std::fs::write(&path, "theirs").unwrap();
        assert_eq!(write(&path, "mine", held), Ok(Wrote::ChangedThere));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "theirs");
        // Changed there to the same thing: nothing is lost.
        assert_eq!(write(&path, "theirs", held), Ok(Wrote::Done));
        assert_eq!(write(&path, "mine", None), Ok(Wrote::Done));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "mine");

        let rights = std::fs::metadata(&path).unwrap().permissions();
        let mut locked = rights;
        locked.set_readonly(true);
        std::fs::set_permissions(&path, locked).unwrap();
        assert!(
            write(&path, "again", None)
                .unwrap_err()
                .contains("read-only")
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "mine");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn what_is_not_a_query_is_refused_in_plain_words() {
        let folder = folder("refused");
        assert_eq!(read(&folder.join("nowhere.sql")), Ok(None));
        assert!(read(&folder).unwrap_err().contains("isn\u{2019}t a file"));
        let path = folder.join("a.sql");
        std::fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
        assert!(read(&path).unwrap_err().contains("UTF-8"));
        std::fs::File::create(&path)
            .unwrap()
            .set_len(LARGEST + 1)
            .unwrap();
        assert!(read(&path).unwrap_err().contains("8 MB"));
        std::fs::remove_dir_all(folder).unwrap();
        assert_eq!(OnDisk::of(""), OnDisk::default());
    }

    #[test]
    fn a_file_is_offered_the_tabs_name() {
        assert_eq!(offered("flights, airlines"), "flights, airlines.sql");
        assert_eq!(offered("refunds.sql"), "refunds.sql");
        assert_eq!(offered("a/b:c"), "a b c.sql");
        assert_eq!(offered("../"), "Query.sql");
        assert!(is_sql("a/B.SQL".as_ref()) && !is_sql("sql".as_ref()));
    }
}
