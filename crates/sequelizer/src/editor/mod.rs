//! The SQL editor view: draws `sequelizer_editor::Editor` with `sequelizer_sql`'s
//! highlighting, and turns keys, the mouse and macOS text input into
//! editor commands. Completion comes from `sequelizer_sql::complete` over the
//! connection's cached catalog, so it costs no round trip.

mod completion;
mod element;
pub(crate) use element::ink;
mod highlight;
mod proposal;
#[cfg(test)]
mod tests;

use std::ops::Range;
use std::sync::Arc;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, EntityInputHandler, EventEmitter,
    FocusHandle, Focusable, KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, ScrollEvent, ShapedLine, UTF16Selection, Window, actions, div, point,
    prelude::*, px,
};
use sequelizer_context::{Catalog, Name};
use sequelizer_editor::{Editor, Motion, Selection};
use sequelizer_sql::Dialect;

use crate::theme;
use completion::Menu;
use element::EditorElement;
use highlight::Highlights;
pub use proposal::{Ghost, Row, Rows};

actions!(
    sql_editor,
    [
        Backspace,
        Delete,
        DeleteWordLeft,
        DeleteWordRight,
        DeleteToLineStart,
        Left,
        Right,
        Up,
        Down,
        WordLeft,
        WordRight,
        LineStart,
        LineEnd,
        DocStart,
        DocEnd,
        PageUp,
        PageDown,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectWordLeft,
        SelectWordRight,
        SelectLineStart,
        SelectLineEnd,
        SelectDocStart,
        SelectDocEnd,
        SelectAll,
        SelectLine,
        SelectNext,
        AddCursorAbove,
        AddCursorBelow,
        Escape,
        Newline,
        Tab,
        Outdent,
        ToggleComment,
        MoveLineUp,
        MoveLineDown,
        DuplicateLine,
        DeleteLine,
        Undo,
        Redo,
        Copy,
        Cut,
        Paste,
        ShowCompletions,
        RunStatement,
        RunAll,
        Explain,
        ExplainRun,
        ShowCharacterPalette,
    ]
);

const CONTEXT: &str = "SqlEditor";

/// The editor's keys, macOS conventions throughout.
pub fn bind_keys(cx: &mut App) {
    let c = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("shift-backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new("alt-backspace", DeleteWordLeft, c),
        KeyBinding::new("alt-delete", DeleteWordRight, c),
        KeyBinding::new("cmd-backspace", DeleteToLineStart, c),
        KeyBinding::new("left", Left, c),
        KeyBinding::new("right", Right, c),
        KeyBinding::new("up", Up, c),
        KeyBinding::new("down", Down, c),
        KeyBinding::new("alt-left", WordLeft, c),
        KeyBinding::new("alt-right", WordRight, c),
        KeyBinding::new("cmd-left", LineStart, c),
        KeyBinding::new("home", LineStart, c),
        KeyBinding::new("cmd-right", LineEnd, c),
        KeyBinding::new("end", LineEnd, c),
        KeyBinding::new("cmd-up", DocStart, c),
        KeyBinding::new("cmd-down", DocEnd, c),
        KeyBinding::new("pageup", PageUp, c),
        KeyBinding::new("pagedown", PageDown, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("shift-up", SelectUp, c),
        KeyBinding::new("shift-down", SelectDown, c),
        KeyBinding::new("alt-shift-left", SelectWordLeft, c),
        KeyBinding::new("alt-shift-right", SelectWordRight, c),
        KeyBinding::new("cmd-shift-left", SelectLineStart, c),
        KeyBinding::new("shift-home", SelectLineStart, c),
        KeyBinding::new("cmd-shift-right", SelectLineEnd, c),
        KeyBinding::new("shift-end", SelectLineEnd, c),
        KeyBinding::new("cmd-shift-up", SelectDocStart, c),
        KeyBinding::new("cmd-shift-down", SelectDocEnd, c),
        KeyBinding::new("cmd-a", SelectAll, c),
        KeyBinding::new("cmd-l", SelectLine, c),
        KeyBinding::new("cmd-d", SelectNext, c),
        KeyBinding::new("cmd-alt-up", AddCursorAbove, c),
        KeyBinding::new("cmd-alt-down", AddCursorBelow, c),
        KeyBinding::new("escape", Escape, c),
        KeyBinding::new("enter", Newline, c),
        KeyBinding::new("shift-enter", Newline, c),
        KeyBinding::new("tab", Tab, c),
        KeyBinding::new("shift-tab", Outdent, c),
        KeyBinding::new("cmd-/", ToggleComment, c),
        KeyBinding::new("alt-up", MoveLineUp, c),
        KeyBinding::new("alt-down", MoveLineDown, c),
        KeyBinding::new("alt-shift-down", DuplicateLine, c),
        KeyBinding::new("cmd-shift-k", DeleteLine, c),
        KeyBinding::new("cmd-z", Undo, c),
        KeyBinding::new("cmd-shift-z", Redo, c),
        KeyBinding::new("cmd-c", Copy, c),
        KeyBinding::new("cmd-x", Cut, c),
        KeyBinding::new("cmd-v", Paste, c),
        KeyBinding::new("ctrl-space", ShowCompletions, c),
        KeyBinding::new("cmd-enter", RunStatement, c),
        KeyBinding::new("cmd-shift-enter", RunAll, c),
        KeyBinding::new("cmd-e", Explain, c),
        KeyBinding::new("cmd-shift-e", ExplainRun, c),
        KeyBinding::new("ctrl-cmd-space", ShowCharacterPalette, c),
    ]);
}

/// What the editor tells its owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorEvent {
    /// Cmd-enter: run this statement (byte range in the text), or the
    /// selection when there is one.
    Run(Range<usize>),
    /// Cmd-shift-enter: run every statement (byte ranges in the text, in
    /// order), or every one in the selection when there is one.
    RunAll(Vec<Range<usize>>),
    /// Cmd-E: the plan for this statement (byte range in the text);
    /// Cmd-shift-E: run it, rolled back, for actual times.
    Explain(Range<usize>, sequelizer_engine::plan::Explain),
    /// The person changed the text (typing, pasting, undo); not a
    /// replacement the app made with `replace_all`.
    Edited,
}

/// Where things were drawn last frame, for the mouse and the input method.
#[derive(Debug, Clone)]
struct Layout {
    /// Window position of the text's top-left, before scrolling.
    text_origin: Point<Pixels>,
    bounds: Bounds<Pixels>,
    line_height: Pixels,
    char_width: Pixels,
    first_line: usize,
    lines: Vec<ShapedLine>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Drag {
    Chars,
    Words,
    Lines,
}

/// The SQL editor.
pub struct SqlEditor {
    editor: Editor,
    focus: FocusHandle,
    highlights: Highlights,
    /// How far the text is scrolled, both ways, never negative.
    scroll: Point<Pixels>,
    /// Scroll so the newest cursor shows, at the next frame.
    autoscroll: bool,
    /// With `autoscroll`: put the cursor's line at the top, not just in
    /// view (a jump to a section).
    pin_top: bool,
    layout: Option<Layout>,
    drag: Option<Drag>,
    menu: Option<Menu>,
    source: Source,
    /// Where the server last found an error, until the next edit.
    error: Option<Range<usize>>,
    /// Shown, not edited: the text moves only by `replace_all`. Moving,
    /// selecting and copying still work.
    read_only: bool,
    /// A change waiting to be kept or undone, the room above it, and the
    /// rows they add that aren't text.
    proposal: Option<proposal::Proposal>,
    room: Option<proposal::Room>,
    /// What the text was, for the lines changed since to be marked.
    marks: Option<proposal::Marks>,
    rows: Rows,
    /// Words shown faintly on the cursor's line while it is empty.
    hint: Option<gpui::SharedString>,
    /// Asks the window what a table is known to hold, for the menu. Asked
    /// each time, so what is known has one home.
    means: Option<Means>,
}

/// What a table is known to hold, in a few words, if anything is known.
pub type Means = Box<dyn Fn(&Name, &App) -> Option<gpui::SharedString>>;

/// What the editor knows of the connection it writes for. The dialect comes
/// from the connection's `Capabilities`, never from naming an engine.
#[derive(Debug, Clone, Default)]
pub struct Source {
    pub dialect: Dialect,
    /// Shared with the rest of the app; completion only reads it.
    pub catalog: Arc<Catalog>,
    /// Where unqualified names resolve, first match wins.
    pub search_path: Vec<Box<str>>,
}

impl Source {
    /// The table a statement meant, where `message` says there is none by
    /// the name in it.
    pub fn meant(&self, sql: &str, message: &str) -> Option<sequelizer_sql::Meant> {
        let path: Vec<&str> = self.search_path.iter().map(|schema| &**schema).collect();
        sequelizer_sql::meant(self.dialect, sql, message, &self.catalog, &path)
    }
}

impl std::fmt::Debug for SqlEditor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqlEditor")
            .field("lines", &self.editor.buffer().line_count())
            .field("cursors", &self.editor.selections().len())
            .finish_non_exhaustive()
    }
}

impl EventEmitter<EditorEvent> for SqlEditor {}

impl Focusable for SqlEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

impl SqlEditor {
    pub fn new(text: &str, cx: &Context<Self>) -> Self {
        let editor = Editor::new(text);
        let source = Source::default();
        let highlights = Highlights::new(source.dialect, editor.buffer());
        Self {
            editor,
            focus: cx.focus_handle(),
            highlights,
            scroll: Point::default(),
            autoscroll: false,
            pin_top: false,
            layout: None,
            drag: None,
            menu: None,
            source,
            error: None,
            read_only: false,
            proposal: None,
            marks: None,
            room: None,
            rows: Rows::default(),
            hint: None,
            means: None,
        }
    }

    /// Shows `hint` faintly on the cursor's line while it is empty.
    pub fn set_hint(&mut self, hint: Option<&'static str>, cx: &mut Context<Self>) {
        self.hint = hint.map(Into::into);
        cx.notify();
    }

    /// Shows what each table holds beside its name as it is offered.
    pub fn set_means(&mut self, means: Means) {
        self.means = Some(means);
    }

    /// An editor that shows `text` and can't change it, as the DDL tab's.
    pub fn read_only(text: &str, cx: &Context<Self>) -> Self {
        Self {
            read_only: true,
            ..Self::new(text, cx)
        }
    }

    /// Puts the newest cursor at the start of `line` (from 0) and scrolls
    /// so that line is at the top.
    pub fn go_to_line(&mut self, line: usize, cx: &mut Context<Self>) {
        let buffer = self.editor.buffer();
        let offset = buffer.line_start(line.min(buffer.line_count().saturating_sub(1)));
        self.act(cx, |editor| editor.click(offset));
        self.pin_top = true;
    }

    /// Puts the cursor on the error marked, if one is.
    pub fn go_to_error(&mut self, cx: &mut Context<Self>) {
        if let Some(start) = self.error.as_ref().map(|error| error.start) {
            self.go_to(start, cx);
        }
    }

    /// Puts the one cursor at `offset`.
    pub fn go_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let offset = self.editor.buffer().clamp(offset);
        self.act(cx, |editor| editor.click(offset));
    }

    /// Marks the word at `offset` as where the server found an error, and
    /// puts the cursor there.
    pub fn mark_error(&mut self, offset: usize, cx: &mut Context<Self>) {
        let offset = self.editor.buffer().clamp(offset);
        let word = sequelizer_editor::text::word_at(self.editor.text(), offset);
        // An error at punctuation or a space still gets one character marked.
        let end = if word.is_empty() {
            self.editor.buffer().clamp(offset + 1).max(offset)
        } else {
            word.end
        };
        self.error = Some(word.start.min(offset)..end);
        self.editor.click(offset);
        self.autoscroll = true;
        cx.notify();
    }

    /// Replaces the whole text, as one undoable edit.
    pub fn replace_all(&mut self, text: &str, cx: &mut Context<Self>) {
        self.menu = None;
        self.editor.select_all();
        self.editor.type_text(text);
        // The app's own change: no `Edited`.
        self.apply_changes(cx);
    }

    /// Replaces `range` with `text`, as one undoable edit.
    pub fn replace_part(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        self.menu = None;
        self.editor
            .set_selections(vec![Selection::new(range.start, range.end)]);
        self.editor.type_text(text);
        // The app's own change: no `Edited`.
        self.apply_changes(cx);
    }

    /// Adds `text` after everything already written, a blank line
    /// between, as one undoable edit, with the cursor at its end. Nothing
    /// that was there changes, but a `;` to end its last statement.
    pub fn append(&mut self, text: &str, cx: &mut Context<Self>) {
        let current = self.editor.text();
        let end = current.len();
        // The last statement there is ended first, or the two would run
        // as one.
        let unended = sequelizer_sql::unterminated(self.source.dialect, current);
        let gap = if current.trim().is_empty() || current.ends_with("\n\n") {
            ""
        } else if current.ends_with('\n') {
            "\n"
        } else {
            "\n\n"
        };
        // The gap and the text typed as one edit.
        let added = format!("{gap}{}", text.trim_end());
        // One edit, so one ⌘Z takes it all back: from the missing `;` (or
        // the end) on, what was there is typed again unchanged.
        let (from, typed) = match unended {
            Some(at) => (at, format!(";{}{added}", current.get(at..).unwrap_or(""))),
            None => (end, added),
        };
        self.edit(cx, |editor| {
            editor.set_selections(vec![Selection::new(from, end)]);
            editor.type_text(&typed);
        });
    }

    /// Asks to run the statement under the newest cursor, as Cmd-Enter does.
    pub fn run_statement(&self, cx: &mut Context<Self>) {
        // A proposed change runs only once kept.
        if let Some(range) = self.statement().filter(|_| self.proposal.is_none()) {
            cx.emit(EditorEvent::Run(range));
        }
    }

    /// Asks for the plan of the statement under the newest cursor, as
    /// Cmd-E (`Plan`) and Cmd-shift-E (`Run`) do.
    pub fn explain(&self, how: sequelizer_engine::plan::Explain, cx: &mut Context<Self>) {
        if let Some(range) = self.statement().filter(|_| self.proposal.is_none()) {
            cx.emit(EditorEvent::Explain(range, how));
        }
    }

    /// The statement under the newest cursor where it is plain words, not
    /// SQL. Asked as the tab is drawn, so a long text isn't looked at.
    pub fn sentence(&self) -> Option<Range<usize>> {
        const LONGEST: usize = 16 * 1024;
        if self.proposal.is_some() || self.editor.text().len() > LONGEST {
            return None;
        }
        self.statement()
            .filter(|range| sequelizer_sql::is_words(self.slice(range.clone())))
    }

    /// Where a new statement goes: the newest cursor, as an empty range.
    pub fn at_cursor(&self) -> Range<usize> {
        let head = self.editor.newest().head;
        head..head
    }

    /// The statement under the newest cursor, or the selection.
    pub fn statement(&self) -> Option<Range<usize>> {
        let newest = self.editor.newest();
        if newest.is_empty() {
            sequelizer_sql::statement_at(self.source.dialect, self.editor.text(), newest.head)
        } else {
            Some(newest.range())
        }
    }

    /// Asks to run every statement, or every one inside the newest
    /// selection, as Cmd-Shift-Enter does.
    pub fn run_all(&self, cx: &mut Context<Self>) {
        let newest = self.editor.newest();
        let text = self.editor.text();
        let within = if newest.is_empty() {
            0..text.len()
        } else {
            newest.range()
        };
        let Some(part) = text.get(within.clone()) else {
            return;
        };
        let ranges: Vec<Range<usize>> = sequelizer_sql::statements(self.source.dialect, part)
            .into_iter()
            .map(|r| r.start + within.start..r.end + within.start)
            .collect();
        if !ranges.is_empty() {
            cx.emit(EditorEvent::RunAll(ranges));
        }
    }

    /// Everything typed.
    pub fn text(&self) -> &str {
        self.editor.text()
    }

    /// Nothing typed but space: the tab says how to begin.
    pub fn is_blank(&self) -> bool {
        self.editor.buffer().text().trim().is_empty()
    }

    /// Where the newest cursor is, a byte offset in the text.
    pub fn cursor_offset(&self) -> usize {
        self.editor.newest().head
    }

    /// Where the newest cursor is, the way people count: line and column
    /// from 1, the column in characters.
    pub fn cursor(&self) -> (usize, usize) {
        self.place(self.editor.newest().head)
    }

    /// Where `offset` is, the way people count: line and column from 1,
    /// the column in characters.
    pub fn place(&self, offset: usize) -> (usize, usize) {
        let buffer = self.editor.buffer();
        let (line, column) = buffer.point(buffer.clamp(offset));
        let before = buffer.line(line).get(..column).unwrap_or("");
        (line + 1, before.chars().count() + 1)
    }

    /// The text in `range`, clamped to the buffer.
    pub fn slice(&self, range: Range<usize>) -> &str {
        let buffer = self.editor.buffer();
        buffer.slice(buffer.clamp(range.start)..buffer.clamp(range.end))
    }

    /// Points the editor at a connection: its dialect, catalog and search
    /// path. A new dialect re-lexes the text, since every colour may change.
    pub fn set_source(&mut self, source: Source, cx: &mut Context<Self>) {
        if source.dialect != self.source.dialect {
            self.highlights = Highlights::new(source.dialect, self.editor.buffer());
        }
        self.source = source;
        self.menu = None;
        cx.notify();
    }

    /// After any command: bring highlighting up to date, keep the cursor
    /// in view, redraw.
    /// After the person's action: the text's new state, and `Edited` if
    /// the text itself changed.
    fn changed(&mut self, cx: &mut Context<Self>) {
        if self.apply_changes(cx) {
            cx.emit(EditorEvent::Edited);
        }
    }

    /// Brings highlighting up to date with the edits made; whether there
    /// were any.
    fn apply_changes(&mut self, cx: &mut Context<Self>) -> bool {
        let changes = self.editor.take_changes();
        let edited = !changes.is_empty();
        if edited {
            self.highlights.apply(&changes, self.editor.buffer());
            // The text changed, so the error's place may no longer be right.
            self.error = None;
            self.mark_changes();
        }
        self.autoscroll = true;
        cx.notify();
        edited
    }

    fn act(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Editor)) {
        self.menu = None;
        f(&mut self.editor);
        self.changed(cx);
    }

    /// Like [`Self::act`], for a command that changes the text: nothing
    /// happens in a read-only editor.
    fn edit(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Editor)) {
        if !self.locked() {
            self.act(cx, f);
        }
    }

    fn motion(&mut self, motion: Motion, select: bool, cx: &mut Context<Self>) {
        self.act(cx, |e| e.move_cursors(motion, select));
    }

    fn page(&self) -> usize {
        self.layout.as_ref().map_or(20, |l| {
            crate::units::index_of(l.bounds.size.height / l.line_height, usize::MAX).max(1)
        })
    }

    // ----- completion -----

    fn refresh_menu(&mut self, open_anyway: bool) {
        let head = self.editor.newest().head;
        let source = &self.source;
        // `complete` takes `&[&str]`; a few pointers per keystroke.
        let path: Vec<&str> = source.search_path.iter().map(AsRef::as_ref).collect();
        self.menu = Menu::new(
            source.dialect,
            self.editor.text(),
            head,
            &source.catalog,
            &path,
            open_anyway,
        );
    }

    /// Types `text` at the cursor and offers what could follow: for
    /// `SEQUELIZER_DEV_SUGGEST`.
    pub fn dev_suggest(&mut self, text: &str, cx: &mut Context<Self>) {
        self.editor.paste(text, false);
        self.changed(cx);
        self.refresh_menu(true);
    }

    fn accept_completion(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(menu) = self.menu.take() else {
            return false;
        };
        if let Some((range, insert)) = menu.chosen() {
            self.editor
                .set_selections(vec![Selection::new(range.start, range.end)]);
            self.editor.paste(insert, false);
            self.changed(cx);
        }
        true
    }

    // ----- mouse -----

    fn offset_at(&self, position: Point<Pixels>) -> usize {
        let Some(layout) = self.layout.as_ref() else {
            return 0;
        };
        let buffer = self.editor.buffer();
        let y = position.y - layout.text_origin.y + self.scroll.y;
        if y < px(0.) {
            return 0;
        }
        let row = crate::units::index_of(y / layout.line_height, usize::MAX);
        let line = self.rows.line_near(row, buffer.line_count());
        let x = position.x - layout.text_origin.x + self.scroll.x;
        let column = line
            .checked_sub(layout.first_line)
            .and_then(|i| layout.lines.get(i))
            .map_or_else(
                || crate::units::index_of((x / layout.char_width).round(), buffer.line(line).len()),
                |shaped| shaped.closest_index_for_x(x),
            );
        buffer.clamp(buffer.line_start(line) + column.min(buffer.line(line).len()))
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.menu = None;
        let offset = self.offset_at(event.position);
        let mode = match event.click_count {
            2 => Drag::Words,
            n if n >= 3 => Drag::Lines,
            _ => Drag::Chars,
        };
        match mode {
            Drag::Words => self.editor.select_word_at(offset),
            Drag::Lines => {
                self.editor.click(offset);
                self.editor.select_lines();
            }
            Drag::Chars if event.modifiers.alt => self.editor.add_cursor(offset),
            Drag::Chars if event.modifiers.shift => self.editor.extend_to(offset),
            Drag::Chars => self.editor.click(offset),
        }
        self.drag = Some(mode);
        self.changed(cx);
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.drag.is_none() || event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let offset = self.offset_at(event.position);
        let newest = self.editor.newest();
        // Words and lines grow by whole units from where the drag began.
        let head = match self.drag {
            Some(Drag::Words) => {
                let word = sequelizer_editor::text::word_at(self.editor.text(), offset);
                if offset < newest.anchor {
                    word.start
                } else {
                    word.end
                }
            }
            Some(Drag::Lines) => {
                let buffer = self.editor.buffer();
                let line = buffer.line_of(offset);
                if offset < newest.anchor {
                    buffer.line_start(line)
                } else {
                    buffer.line_start(line + 1)
                }
            }
            _ => offset,
        };
        self.editor.extend_to(head);
        self.changed(cx);
    }

    fn mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.drag = None;
    }

    fn scroll_wheel(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(layout) = self.layout.as_ref() else {
            return;
        };
        let delta = crate::sideways::one_way(event, layout.line_height, cx);
        let lines = crate::units::px_of(self.editor.buffer().line_count() + self.rows.ghosts());
        let max_y = (layout.line_height * lines - layout.bounds.size.height
            + layout.line_height * 3.)
            .max(px(0.));
        self.scroll = point(
            (self.scroll.x - delta.x).max(px(0.)),
            (self.scroll.y - delta.y).clamp(px(0.), max_y),
        );
        cx.notify();
    }

    /// Scrolls just enough that the newest cursor shows, with a margin.
    fn scroll_to_cursor(
        &mut self,
        viewport: Bounds<Pixels>,
        line_height: Pixels,
        char_width: Pixels,
    ) {
        if !std::mem::take(&mut self.autoscroll) {
            return;
        }
        let (line, column) = self.editor.buffer().point(self.editor.newest().head);
        let top = line_height * crate::units::px_of(self.rows.row_of(line));
        if std::mem::take(&mut self.pin_top) {
            self.scroll = point(px(0.), top);
            return;
        }
        let margin = line_height * 2.;
        let height = viewport.size.height;
        self.scroll.y = if top < self.scroll.y + margin {
            (top - margin).max(px(0.))
        } else if top + line_height > self.scroll.y + height - margin {
            top + line_height + margin - height
        } else {
            self.scroll.y
        };
        let x = char_width * crate::units::px_of(column);
        let width = viewport.size.width;
        self.scroll.x = if x < self.scroll.x {
            (x - char_width * 4.).max(px(0.))
        } else if x > self.scroll.x + width - char_width * 4. {
            x - width + char_width * 8.
        } else {
            self.scroll.x
        };
    }

    /// Text that fits is never scrolled sideways, and longer text no further
    /// than its longest line: a nudge on a trackpad would push it out of
    /// sight. Kept as each frame is drawn, so a line made shorter or a
    /// window made wider brings the text back too.
    fn keep_text_in_view(&mut self, width: Pixels, char_width: Pixels) {
        // Nearly always; the lines are only gone through once scrolled.
        if self.scroll.x <= px(0.) {
            return;
        }
        let buffer = self.editor.buffer();
        let longest = (0..buffer.line_count()).fold(0, |longest: usize, line| {
            // Its bytes are known without reading it; its letters aren't.
            if buffer.line_range(line).len() > longest {
                longest.max(buffer.line(line).chars().count())
            } else {
                longest
            }
        });
        // Letters wider than the rest are known once they are drawn.
        let drawn = self.layout.iter().flat_map(|layout| &layout.lines);
        let widest = drawn
            .map(|line| line.width)
            .fold(char_width * crate::units::px_of(longest), Pixels::max);
        // The same room past a line's end as following the cursor leaves.
        let furthest = if widest + char_width * 4. <= width {
            px(0.)
        } else {
            widest + char_width * 8. - width
        };
        self.scroll.x = self.scroll.x.min(furthest);
    }

    // ----- actions -----

    /// Deleting and moving.
    fn register_moves(div: gpui::Div, cx: &Context<Self>) -> gpui::Div {
        div.on_action(cx.listener(|v, _: &Backspace, _, cx| {
            let open = v.menu.is_some();
            v.edit(cx, Editor::backspace);
            if open {
                v.refresh_menu(false);
            }
        }))
        .on_action(cx.listener(|v, _: &Delete, _, cx| v.edit(cx, Editor::delete)))
        .on_action(cx.listener(|v, _: &DeleteWordLeft, _, cx| v.edit(cx, Editor::delete_word_left)))
        .on_action(
            cx.listener(|v, _: &DeleteWordRight, _, cx| v.edit(cx, Editor::delete_word_right)),
        )
        .on_action(
            cx.listener(|v, _: &DeleteToLineStart, _, cx| v.edit(cx, Editor::delete_to_line_start)),
        )
        .on_action(cx.listener(|v, _: &Left, _, cx| v.motion(Motion::Left, false, cx)))
        .on_action(cx.listener(|v, _: &Right, _, cx| v.motion(Motion::Right, false, cx)))
        .on_action(cx.listener(|v, _: &Up, _, cx| {
            if let Some(menu) = v.menu.as_mut() {
                menu.step(-1);
                cx.notify();
            } else {
                v.motion(Motion::Up, false, cx);
            }
        }))
        .on_action(cx.listener(|v, _: &Down, _, cx| {
            if let Some(menu) = v.menu.as_mut() {
                menu.step(1);
                cx.notify();
            } else {
                v.motion(Motion::Down, false, cx);
            }
        }))
        .on_action(cx.listener(|v, _: &WordLeft, _, cx| v.motion(Motion::WordLeft, false, cx)))
        .on_action(cx.listener(|v, _: &WordRight, _, cx| v.motion(Motion::WordRight, false, cx)))
        .on_action(cx.listener(|v, _: &LineStart, _, cx| v.motion(Motion::LineStart, false, cx)))
        .on_action(cx.listener(|v, _: &LineEnd, _, cx| v.motion(Motion::LineEnd, false, cx)))
        .on_action(cx.listener(|v, _: &DocStart, _, cx| v.motion(Motion::DocStart, false, cx)))
        .on_action(cx.listener(|v, _: &DocEnd, _, cx| v.motion(Motion::DocEnd, false, cx)))
        .on_action(cx.listener(|v, _: &PageUp, _, cx| {
            let n = v.page();
            v.motion(Motion::PageUp(n), false, cx);
        }))
        .on_action(cx.listener(|v, _: &PageDown, _, cx| {
            let n = v.page();
            v.motion(Motion::PageDown(n), false, cx);
        }))
    }

    /// Selecting, editing, the clipboard, completion and running.
    fn register_edits(div: gpui::Div, cx: &Context<Self>) -> gpui::Div {
        div.on_action(cx.listener(|v, _: &SelectLeft, _, cx| v.motion(Motion::Left, true, cx)))
            .on_action(cx.listener(|v, _: &SelectRight, _, cx| v.motion(Motion::Right, true, cx)))
            .on_action(cx.listener(|v, _: &SelectUp, _, cx| v.motion(Motion::Up, true, cx)))
            .on_action(cx.listener(|v, _: &SelectDown, _, cx| v.motion(Motion::Down, true, cx)))
            .on_action(
                cx.listener(|v, _: &SelectWordLeft, _, cx| v.motion(Motion::WordLeft, true, cx)),
            )
            .on_action(
                cx.listener(|v, _: &SelectWordRight, _, cx| v.motion(Motion::WordRight, true, cx)),
            )
            .on_action(
                cx.listener(|v, _: &SelectLineStart, _, cx| v.motion(Motion::LineStart, true, cx)),
            )
            .on_action(
                cx.listener(|v, _: &SelectLineEnd, _, cx| v.motion(Motion::LineEnd, true, cx)),
            )
            .on_action(
                cx.listener(|v, _: &SelectDocStart, _, cx| v.motion(Motion::DocStart, true, cx)),
            )
            .on_action(cx.listener(|v, _: &SelectDocEnd, _, cx| v.motion(Motion::DocEnd, true, cx)))
            .on_action(cx.listener(|v, _: &SelectAll, _, cx| v.act(cx, Editor::select_all)))
            .on_action(cx.listener(|v, _: &SelectLine, _, cx| v.act(cx, Editor::select_lines)))
            .on_action(
                cx.listener(|v, _: &SelectNext, _, cx| v.act(cx, Editor::select_next_occurrence)),
            )
            .on_action(cx.listener(|v, _: &AddCursorAbove, _, cx| {
                v.act(cx, |e| e.add_cursor_vertically(false));
            }))
            .on_action(cx.listener(|v, _: &AddCursorBelow, _, cx| {
                v.act(cx, |e| e.add_cursor_vertically(true));
            }))
            .on_action(cx.listener(|v, _: &Escape, _, cx| {
                if v.menu.take().is_some() {
                    cx.notify();
                } else {
                    v.act(cx, Editor::single_cursor);
                }
            }))
            .on_action(cx.listener(|v, _: &Newline, _, cx| {
                if !v.accept_completion(cx) {
                    v.edit(cx, Editor::newline);
                }
            }))
            .on_action(cx.listener(|v, _: &Tab, _, cx| {
                if !v.accept_completion(cx) {
                    v.edit(cx, Editor::tab);
                }
            }))
            .on_action(cx.listener(|v, _: &Outdent, _, cx| v.edit(cx, Editor::outdent)))
            .on_action(
                cx.listener(|v, _: &ToggleComment, _, cx| v.edit(cx, Editor::toggle_comment)),
            )
            .on_action(cx.listener(|v, _: &MoveLineUp, _, cx| v.edit(cx, |e| e.move_lines(false))))
            .on_action(cx.listener(|v, _: &MoveLineDown, _, cx| v.edit(cx, |e| e.move_lines(true))))
            .on_action(
                cx.listener(|v, _: &DuplicateLine, _, cx| v.edit(cx, Editor::duplicate_lines)),
            )
            .on_action(cx.listener(|v, _: &DeleteLine, _, cx| v.edit(cx, Editor::delete_lines)))
            .on_action(cx.listener(|v, _: &Undo, _, cx| {
                v.edit(cx, |e| {
                    e.undo();
                });
            }))
            .on_action(cx.listener(|v, _: &Redo, _, cx| {
                v.edit(cx, |e| {
                    e.redo();
                });
            }))
    }

    /// The clipboard, completion and running.
    fn register_clipboard(div: gpui::Div, cx: &Context<Self>) -> gpui::Div {
        div.on_action(cx.listener(|v, _: &Copy, _, cx| {
            let (text, whole) = v.editor.copy();
            cx.write_to_clipboard(clipboard(text, whole));
        }))
        .on_action(cx.listener(|v, _: &Cut, _, cx| {
            if v.locked() {
                return;
            }
            v.menu = None;
            let (text, whole) = v.editor.cut();
            cx.write_to_clipboard(clipboard(text, whole));
            v.changed(cx);
        }))
        .on_action(cx.listener(|v, _: &Paste, _, cx| {
            if let Some(item) = cx.read_from_clipboard() {
                let whole = item.metadata().is_some_and(|m| m == WHOLE_LINES);
                if let Some(text) = item.text() {
                    v.edit(cx, |e| e.paste(&text, whole));
                }
            }
        }))
        .on_action(cx.listener(|v, _: &ShowCompletions, _, cx| {
            if v.read_only {
                return;
            }
            v.refresh_menu(true);
            cx.notify();
        }))
        .on_action(cx.listener(|v, _: &RunStatement, _, cx| v.run_statement(cx)))
        .on_action(cx.listener(|v, _: &RunAll, _, cx| v.run_all(cx)))
        .on_action(cx.listener(|v, _: &Explain, _, cx| {
            v.explain(sequelizer_engine::plan::Explain::Plan, cx);
        }))
        .on_action(cx.listener(|v, _: &ExplainRun, _, cx| {
            v.explain(sequelizer_engine::plan::Explain::Run, cx);
        }))
        .on_action(cx.listener(|_, _: &ShowCharacterPalette, window, _| {
            window.show_character_palette();
        }))
    }
}

/// Clipboard metadata marking whole-line copies, so pasting puts them on
/// their own line as other Mac code editors do.
const WHOLE_LINES: &str = "sequelizer:whole-lines";

fn clipboard(text: String, whole: bool) -> ClipboardItem {
    if whole {
        ClipboardItem::new_string_with_metadata(text, WHOLE_LINES.to_owned())
    } else {
        ClipboardItem::new_string(text)
    }
}

impl Render for SqlEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let menu = self
            .menu
            .as_ref()
            .zip(self.layout.as_ref())
            .and_then(|(menu, layout)| {
                let means = |name: &Name| self.means.as_ref()?(name, cx);
                Some(menu.render(self.menu_anchor(layout)?, means, palette))
            });
        let root = div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .cursor(CursorStyle::IBeam)
            .bg(gpui::rgb(palette.work))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_scroll(cx.listener(Self::scroll_wheel));
        let laid = self.room.as_ref().map(|room| {
            let top = px(element::TEXT_PAD)
                + px(element::LINE_HEIGHT) * crate::units::px_of(self.rows.first_before(room.line))
                - self.scroll.y;
            div()
                .absolute()
                .top(top)
                .left(px(element::ROOM_LEFT))
                .right(px(element::ROOM_LEFT))
                .h(px(element::LINE_HEIGHT) * crate::units::px_of(room.rows))
                // A view handle is a cheap reference.
                .child(room.view.clone())
        });
        Self::register_clipboard(Self::register_edits(Self::register_moves(root, cx), cx), cx)
            .relative()
            .child(EditorElement::new(cx.entity()))
            .children(laid)
            .children(menu)
    }
}

impl SqlEditor {
    /// Where the menu opens: under the start of the word being completed.
    fn menu_anchor(&self, layout: &Layout) -> Option<Point<Pixels>> {
        let menu = self.menu.as_ref()?;
        let buffer = self.editor.buffer();
        let (line, column) = buffer.point(menu.replace_start());
        let x = layout
            .lines
            .get(line.checked_sub(layout.first_line)?)
            .map_or_else(
                || layout.char_width * crate::units::px_of(column),
                |l| l.x_for_index(column),
            );
        Some(point(
            layout.text_origin.x + x - self.scroll.x,
            layout.text_origin.y
                + layout.line_height * crate::units::px_of(self.rows.row_of(line) + 1)
                - self.scroll.y,
        ))
    }
}

impl EntityInputHandler for SqlEditor {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let buffer = self.editor.buffer();
        let range = buffer.from_utf16(range_utf16.start)..buffer.from_utf16(range_utf16.end);
        actual_range.replace(buffer.to_utf16(range.start)..buffer.to_utf16(range.end));
        // The platform asks for an owned copy.
        Some(buffer.slice(range).to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let newest = self.editor.newest();
        let buffer = self.editor.buffer();
        Some(UTF16Selection {
            range: buffer.to_utf16(newest.start())..buffer.to_utf16(newest.end()),
            reversed: newest.is_reversed(),
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let buffer = self.editor.buffer();
        self.editor
            .marked_range()
            .map(|r| buffer.to_utf16(r.start)..buffer.to_utf16(r.end))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.editor.unmark();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.locked() {
            return;
        }
        self.editor.replace_text_in_range(range_utf16, text);
        self.changed(cx);
        // Completion follows typing: open on a word character or a dot,
        // close on anything else.
        let continues = text
            .chars()
            .last()
            .is_some_and(|c| sequelizer_editor::text::is_word(c) || c == '.');
        if continues {
            self.refresh_menu(false);
        } else {
            self.menu = None;
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        selected_utf16: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.locked() {
            return;
        }
        self.editor
            .replace_and_mark(range_utf16, text, selected_utf16);
        self.changed(cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.layout.as_ref()?;
        let buffer = self.editor.buffer();
        let (line, column) = buffer.point(buffer.from_utf16(range_utf16.start));
        let shaped = layout.lines.get(line.checked_sub(layout.first_line)?)?;
        let top = layout.text_origin.y
            + layout.line_height * crate::units::px_of(self.rows.row_of(line))
            - self.scroll.y;
        let left = layout.text_origin.x + shaped.x_for_index(column) - self.scroll.x;
        Some(Bounds::new(
            point(left, top),
            gpui::size(layout.char_width, layout.line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let offset = self.offset_at(point);
        Some(self.editor.buffer().to_utf16(offset))
    }
}
