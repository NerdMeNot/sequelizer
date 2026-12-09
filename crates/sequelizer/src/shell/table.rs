//! A table's tab: its name and size over sub-tabs for its rows, structure,
//! indexes, relations, triggers, policies, grants and DDL, as the
//! `TableView` boards draw them.
//!
//! Everything but Data comes from one read of the catalog
//! ([`Connection::table`], one round trip), made when the tab opens and
//! again on Refresh; switching sub-tabs reads nothing. Data is the tab's
//! own results grid. The view holds no connection: the shell asks it to
//! read, so a window that switches database never keeps the old one open.

use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    AnyElement, ClipboardItem, Context, Div, Entity, EventEmitter, FocusHandle, Focusable,
    IntoElement, ParentElement, Render, SharedString, Styled, Task, Window, div, prelude::*, px,
    rgb,
};
use sequelizer_engine::{
    ColumnDefault, ConstraintKind, DdlOptions, DdlSection, Distinct, IndexKind, Privileges,
    Reference, Script, Shape, TableDetails, TriggerState,
};

use crate::assets::Icon;
use crate::db::{Connection, TableRead};
use crate::editor::{Source, SqlEditor};
use crate::grid::ResultGrid;
use crate::theme::size::{
    CARD_HEAD, CARD_ROW, ICON_SMALL, RADIUS_LARGE, RADIUS_SMALL, S1, S2, S3, S4, S6, TABS,
};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind, badge, icon};
use crate::units;

/// The table tab's sub-tabs, in the order they show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sub {
    Data,
    Structure,
    Indexes,
    Relations,
    Triggers,
    Policies,
    Grants,
    Ddl,
}

impl Sub {
    const ALL: [Self; 8] = [
        Self::Data,
        Self::Structure,
        Self::Indexes,
        Self::Relations,
        Self::Triggers,
        Self::Policies,
        Self::Grants,
        Self::Ddl,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::Data => "Data",
            Self::Structure => "Structure",
            Self::Indexes => "Indexes",
            Self::Relations => "Relations",
            Self::Triggers => "Triggers",
            Self::Policies => "Policies",
            Self::Grants => "Grants",
            Self::Ddl => "Info & DDL",
        }
    }

    /// `SEQUELIZER_DEV_SUBTAB`'s words for each.
    fn named(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|sub| {
            let first = sub.label().split(' ').next().unwrap_or_default();
            first.eq_ignore_ascii_case(word)
                || (*sub == Self::Ddl && word.eq_ignore_ascii_case("ddl"))
        })
    }

    /// How many the tab's label counts, once the table is read.
    fn count(self, details: &TableDetails) -> Option<usize> {
        let counts = details.counts();
        match self {
            Self::Data | Self::Ddl => None,
            Self::Structure => Some(counts.columns),
            Self::Indexes => Some(counts.indexes),
            Self::Relations => Some(counts.relations),
            Self::Triggers => Some(counts.triggers),
            Self::Policies => Some(counts.policies),
            Self::Grants => Some(counts.grants),
        }
    }
}

/// What the view asks of the shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TableEvent {
    /// Read the table again.
    Refresh,
    /// Open this text in a new query tab.
    OpenSql(String),
}

/// The read of the table's details.
enum Read {
    /// Kept so the read isn't dropped; replaced when it answers.
    Reading {
        _task: Task<()>,
    },
    Ready(Box<TableRead>),
    /// Not there: dropped or renamed since the list was read.
    Missing,
    Failed(Box<str>),
}

/// The DDL sub-tab: what the script includes, the script itself once
/// built, and the editor showing it.
struct Ddl {
    options: DdlOptions,
    /// Built when the sub-tab first shows, and again when an option changes.
    script: Option<Script>,
    editor: Entity<SqlEditor>,
}

pub(super) struct TableView {
    appearance: Appearance,
    focus: FocusHandle,
    schema: SharedString,
    name: SharedString,
    /// Where it is: "prod-orders · orders · public".
    place: SharedString,
    read: Read,
    shown: Sub,
    /// The tab's results grid: Data.
    grid: Entity<ResultGrid>,
    /// Whether the server records when an index was last used.
    index_last_used: bool,
    ddl: Ddl,
}

impl EventEmitter<TableEvent> for TableView {}

impl Focusable for TableView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

/// Who the view is for and where it shows.
pub(super) struct Opened<'a> {
    pub(super) schema: &'a str,
    pub(super) name: &'a str,
    pub(super) place: String,
    pub(super) grid: Entity<ResultGrid>,
    pub(super) index_last_used: bool,
    pub(super) source: Source,
    pub(super) appearance: Appearance,
}

impl TableView {
    pub(super) fn new(opened: Opened<'_>, cx: &mut Context<Self>) -> Self {
        let Opened {
            schema,
            name,
            place,
            grid,
            index_last_used,
            source,
            appearance,
        } = opened;
        let editor = cx.new(|cx| {
            let mut editor = SqlEditor::read_only("", cx);
            editor.set_source(source, cx);
            editor.set_appearance(appearance, cx);
            editor
        });
        // SEQUELIZER_DEV_SUBTAB: the sub-tab a table opens on, for
        // screenshots. For development, never in normal use.
        let shown = std::env::var("SEQUELIZER_DEV_SUBTAB")
            .ok()
            .and_then(|word| Sub::named(&word))
            .unwrap_or(Sub::Data);
        Self {
            appearance,
            focus: cx.focus_handle(),
            // The view's own copies, for its header and its reads.
            schema: SharedString::from(schema.to_owned()),
            name: SharedString::from(name.to_owned()),
            place: place.into(),
            read: Read::Missing,
            shown,
            grid,
            index_last_used,
            ddl: Ddl {
                options: DdlOptions::default(),
                script: None,
                editor,
            },
        }
    }

    /// Reads the table's details on `connection`; what shows now stays
    /// until they come.
    pub(super) fn load(&mut self, connection: &Connection, cx: &mut Context<Self>) {
        let reading = connection.table(&self.schema, &self.name);
        let task = cx.spawn(async move |view, cx| {
            let read = reading.await;
            view.update(cx, |view, cx| {
                view.read = match read {
                    Ok(Some(table)) => Read::Ready(Box::new(table)),
                    Ok(None) => Read::Missing,
                    Err(error) => Read::Failed(error.to_string().into()),
                };
                view.ddl.script = None;
                if view.shown == Sub::Ddl {
                    view.build_ddl(cx);
                }
                cx.notify();
            })
            .ok();
        });
        self.read = Read::Reading { _task: task };
        cx.notify();
    }

    pub(super) fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        self.ddl
            .editor
            .update(cx, |editor, cx| editor.set_appearance(appearance, cx));
        cx.notify();
    }

    fn table(&self) -> Option<&TableRead> {
        match &self.read {
            Read::Ready(table) => Some(table),
            _ => None,
        }
    }

    fn show(&mut self, sub: Sub, cx: &mut Context<Self>) {
        self.shown = sub;
        if sub == Sub::Ddl && self.ddl.script.is_none() {
            self.build_ddl(cx);
        }
        cx.notify();
    }

    /// Builds the script with the options chosen and puts it in the editor.
    fn build_ddl(&mut self, cx: &mut Context<Self>) {
        let Some(script) = self.table().map(|table| table.ddl(self.ddl.options)) else {
            return;
        };
        self.ddl.editor.update(cx, |editor, cx| {
            editor.replace_all(&script.text, cx);
            // Read from the top, not where replacing left the cursor.
            editor.go_to_line(0, cx);
        });
        self.ddl.script = Some(script);
    }

    fn toggle(&mut self, section: DdlSection, cx: &mut Context<Self>) {
        let options = &mut self.ddl.options;
        match section {
            DdlSection::Constraints => options.constraints = !options.constraints,
            DdlSection::Indexes => options.indexes = !options.indexes,
            DdlSection::Triggers => options.triggers = !options.triggers,
            DdlSection::Comments => options.comments = !options.comments,
            DdlSection::Grants => options.grants = !options.grants,
            DdlSection::Table | DdlSection::Policies => return,
        }
        self.build_ddl(cx);
        cx.notify();
    }

    fn toggle_if_not_exists(&mut self, cx: &mut Context<Self>) {
        self.ddl.options.if_not_exists = !self.ddl.options.if_not_exists;
        self.build_ddl(cx);
        cx.notify();
    }

    fn go_to_section(&self, line: usize, cx: &mut Context<Self>) {
        self.ddl
            .editor
            .update(cx, |editor, cx| editor.go_to_line(line, cx));
    }

    // ---- Drawing ----

    fn header(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let summary = self.table().map(|table| summary(table.details()));
        let reading = matches!(self.read, Read::Reading { .. });
        div()
            .flex_none()
            .bg(rgb(palette.work))
            .border_b_1()
            .border_color(rgb(palette.border))
            .child(
                div()
                    .px(px(S6))
                    .pt(px(S4))
                    .flex()
                    .items_start()
                    .gap(px(S4))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .body()
                                    .text_color(rgb(palette.muted))
                                    .truncate()
                                    .child(self.place.clone()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_end()
                                    .gap(px(S6))
                                    .min_w_0()
                                    .child(
                                        div()
                                            .mono_headline()
                                            .text_color(rgb(palette.work_text))
                                            .truncate()
                                            .child(self.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .pb(px(3.))
                                            .body()
                                            .tabular()
                                            .text_color(rgb(palette.muted))
                                            .truncate()
                                            .child(summary.unwrap_or_else(|| {
                                                if reading { "Reading…" } else { "" }.to_owned()
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        Button::new("refresh-table", "Refresh")
                            .kind(Kind::Quiet)
                            .small()
                            .disabled(reading)
                            .render(palette)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(TableEvent::Refresh))),
                    ),
            )
            .child(self.sub_tabs(palette, cx))
    }

    fn sub_tabs(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let details = self.table().map(TableRead::details);
        let tabs = Sub::ALL.into_iter().map(|sub| {
            let here = sub == self.shown;
            let strong = palette.work_text;
            let count = details.and_then(|d| sub.count(d));
            div()
                .id(sub.label())
                .relative()
                .h_full()
                .px(px(S2 + 2.))
                .flex()
                .items_center()
                .gap(px(5.))
                .cursor_pointer()
                .when(here, |d| {
                    d.semibold().text_color(rgb(strong)).child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left(px(S1))
                            .right(px(S1))
                            .h(px(2.))
                            .rounded(px(1.))
                            .bg(rgb(palette.accent)),
                    )
                })
                .when(!here, |d| {
                    d.text_color(rgb(palette.muted))
                        .hover(move |s| s.text_color(rgb(strong)))
                })
                .child(sub.label())
                .children(count.map(|n| {
                    div()
                        .small()
                        .tabular()
                        .text_color(rgb(palette.muted))
                        .child(n.to_string())
                }))
                .on_click(cx.listener(move |view, _, _, cx| view.show(sub, cx)))
        });
        div()
            .h(px(TABS))
            .px(px(S4))
            .flex()
            .items_center()
            .body()
            .children(tabs)
    }

    /// Reading, missing or failed: said in the middle of the body.
    fn not_ready(&self, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let (title, words, retry): (String, String, bool) = match &self.read {
            Read::Ready(_) => return None,
            Read::Reading { .. } => (
                String::new(),
                "Reading the table’s details from the catalog…".to_owned(),
                false,
            ),
            Read::Missing => (
                format!("{} isn’t there any more", self.name),
                "It was dropped or renamed after the list was read. Refresh the explorer to \
                 see what is there now."
                    .to_owned(),
                false,
            ),
            Read::Failed(message) => (
                "Couldn’t read the table’s details".to_owned(),
                message.to_string(),
                true,
            ),
        };
        Some(
            div().p(px(S6)).child(
                card(palette)
                    .p(px(S6))
                    .flex()
                    .flex_col()
                    .gap(px(S2))
                    .when(!title.is_empty(), |d| {
                        d.child(
                            div()
                                .title()
                                .text_color(rgb(palette.work_text))
                                .child(title),
                        )
                    })
                    .child(div().body().text_color(rgb(palette.muted)).child(words))
                    .when(retry, |d| {
                        d.child(
                            div().pt(px(S2)).child(
                                Button::new("retry-table", "Try again")
                                    .render(palette)
                                    .on_click(
                                        cx.listener(|_, _, _, cx| cx.emit(TableEvent::Refresh)),
                                    ),
                            ),
                        )
                    }),
            ),
        )
    }

    fn body(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        if self.shown == Sub::Data {
            // An entity handle is a cheap reference.
            return div()
                .flex_1()
                .min_h_0()
                .child(self.grid.clone())
                .into_any_element();
        }
        if let Some(note) = self.not_ready(palette, cx) {
            return div().flex_1().child(note).into_any_element();
        }
        let Some(table) = self.table() else {
            return div().flex_1().into_any_element();
        };
        let details = table.details();
        if self.shown == Sub::Ddl {
            return self.ddl_tab(details, palette, cx).into_any_element();
        }
        let cards: Vec<AnyElement> = match self.shown {
            Sub::Structure => structure(details, palette),
            Sub::Indexes => indexes(details, self.index_last_used, palette),
            Sub::Relations => vec![relations(&self.name, details, palette)],
            Sub::Triggers => vec![triggers(&self.name, details, palette)],
            Sub::Policies => vec![policies(&self.name, details, palette)],
            Sub::Grants => vec![grants(details, palette)],
            Sub::Data | Sub::Ddl => Vec::new(),
        };
        div()
            .id("table-cards")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(S6))
            .flex()
            .flex_col()
            .gap(px(S4))
            .children(cards)
            .into_any_element()
    }

    fn ddl_tab(&self, details: &TableDetails, palette: &Palette, cx: &Context<Self>) -> Div {
        let lines = self.ddl.script.as_ref().map_or(0, Script::line_count);
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(info(details, palette))
            .child(self.ddl_options(palette, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.sections(lines, palette, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .flex_none()
                                    .h(px(CARD_HEAD))
                                    .px(px(S4))
                                    .flex()
                                    .items_center()
                                    .gap(px(S2))
                                    .border_b_1()
                                    .border_color(rgb(palette.border))
                                    .small()
                                    .tabular()
                                    .text_color(rgb(palette.muted))
                                    .child(
                                        div()
                                            .mono()
                                            .text_color(rgb(palette.work_text))
                                            .child(format!("{}.{}.sql", self.schema, self.name)),
                                    )
                                    .child(format!(
                                        "· built from the catalog, not a dump · {}",
                                        units::count(
                                            u64::try_from(lines).unwrap_or(u64::MAX),
                                            "line",
                                            "lines"
                                        )
                                    )),
                            )
                            .child(div().flex_1().min_h_0().child(self.ddl.editor.clone())),
                    ),
            )
    }

    /// What the script includes, and what to do with it.
    fn ddl_options(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let options = self.ddl.options;
        let ready = self.ddl.script.is_some();
        let boxes = [
            (DdlSection::Constraints, "Constraints", options.constraints),
            (DdlSection::Indexes, "Indexes", options.indexes),
            (DdlSection::Triggers, "Triggers", options.triggers),
            (DdlSection::Comments, "Comments", options.comments),
            (DdlSection::Grants, "Owner & grants", options.grants),
        ]
        .into_iter()
        .map(|(section, label, on)| {
            check_box(("ddl-option", section as usize), label, on, palette)
                .on_click(cx.listener(move |view, _, _, cx| view.toggle(section, cx)))
        });
        div()
            .flex_none()
            .px(px(S6))
            .py(px(S3))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(S4))
            .border_b_1()
            .border_color(rgb(palette.border))
            .children(boxes)
            .child(
                check_box(
                    "ddl-if-not-exists",
                    "IF NOT EXISTS",
                    options.if_not_exists,
                    palette,
                )
                .on_click(cx.listener(|view, _, _, cx| view.toggle_if_not_exists(cx))),
            )
            .child(div().flex_1())
            .child(
                Button::new("ddl-copy", "Copy")
                    .small()
                    .disabled(!ready)
                    .render(palette)
                    .on_click(cx.listener(|view, _, _, cx| {
                        if let Some(script) = &view.ddl.script {
                            // The clipboard keeps its own copy.
                            cx.write_to_clipboard(ClipboardItem::new_string(script.text.clone()));
                        }
                    })),
            )
            .child(
                Button::new("ddl-open", "Open in SQL tab")
                    .small()
                    .disabled(!ready)
                    .render(palette)
                    .on_click(cx.listener(|view, _, _, cx| {
                        if let Some(script) = &view.ddl.script {
                            // The new tab's editor keeps its own copy.
                            cx.emit(TableEvent::OpenSql(script.text.clone()));
                        }
                    })),
            )
    }

    /// The script's sections, each jumping to where it starts; one
    /// switched off says so.
    fn sections(&self, lines: usize, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let options = self.ddl.options;
        let found = self
            .ddl
            .script
            .as_ref()
            .map_or(&[][..], |s| &s.sections[..]);
        let row =
            |id: usize, label: &'static str, note: String, line: Option<usize>, strong: bool| {
                div()
                    .id(("ddl-section", id))
                    .h(px(30.))
                    .px(px(S3))
                    .flex()
                    .items_center()
                    .justify_between()
                    .rounded(px(RADIUS_SMALL))
                    .body()
                    .text_color(rgb(if line.is_some() {
                        palette.work_text
                    } else {
                        palette.muted
                    }))
                    .when(strong, |d| d.semibold().bg(rgb(palette.chip)))
                    .when(line.is_some() && !strong, |d| {
                        let hover = palette.hover;
                        d.cursor_pointer().hover(move |s| s.bg(rgb(hover)))
                    })
                    .child(label)
                    .child(
                        div()
                            .small()
                            .tabular()
                            .text_color(rgb(palette.muted))
                            .child(note),
                    )
                    .when_some(line, |d, line| {
                        d.on_click(cx.listener(move |view, _, _, cx| view.go_to_section(line, cx)))
                    })
            };
        let full = row(99, "Full script", format!("{lines} ln"), Some(0), true);
        let each = DdlSection::ALL.into_iter().enumerate().map(|(i, section)| {
            let on = match section {
                DdlSection::Table | DdlSection::Policies => true,
                DdlSection::Constraints => options.constraints,
                DdlSection::Indexes => options.indexes,
                DdlSection::Triggers => options.triggers,
                DdlSection::Comments => options.comments,
                DdlSection::Grants => options.grants,
            };
            let here = found.iter().find(|(s, _, _)| *s == section);
            let (note, line) = match (on, here) {
                (false, _) => ("off".to_owned(), None),
                (true, None) => ("none".to_owned(), None),
                (true, Some((DdlSection::Table, _, columns))) => {
                    (format!("{columns} cols"), here.map(|(_, r, _)| r.start))
                }
                (true, Some((_, range, items))) => (items.to_string(), Some(range.start)),
            };
            row(i, section.label(), note, line, false)
        });
        div()
            .w(px(200.))
            .flex_none()
            .p(px(S2))
            .flex()
            .flex_col()
            .gap(px(2.))
            .border_r_1()
            .border_color(rgb(palette.border))
            .child(
                div()
                    .px(px(S3))
                    .pt(px(S1))
                    .pb(px(S2))
                    .caption()
                    .semibold()
                    .text_color(rgb(palette.muted))
                    .child("SECTIONS"),
            )
            .child(full)
            .children(each)
            .child(div().flex_1())
            .child(
                div()
                    .px(px(S3))
                    .pb(px(S2))
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(
                        "Sections jump within one script. The whole script is what Copy \
                         and Open in SQL tab use.",
                    ),
            )
    }
}

impl Render for TableView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.tabs))
            .text_color(rgb(palette.work_text))
            .child(self.header(palette, cx))
            .child(self.body(palette, cx))
    }
}

// ---- The header's summary and the info strip ----

/// "48.2 M rows (estimate) · 40.0 GB heap · 9.4 GB indexes · 614 MB TOAST".
fn summary(details: &TableDetails) -> String {
    let about = &details.about;
    let rows = about.rows.map_or_else(
        || "rows not counted yet".to_owned(),
        |n| format!("{} rows (estimate)", units::compact(n)),
    );
    let mut parts = vec![
        rows,
        format!("{} heap", units::bytes(about.heap_bytes)),
        format!("{} indexes", units::bytes(about.index_bytes)),
    ];
    if about.toast_bytes > 0 {
        parts.push(format!("{} TOAST", units::bytes(about.toast_bytes)));
    }
    parts.join(" · ")
}

fn seconds(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn now() -> u64 {
    seconds(SystemTime::now())
}

/// The table's facts over its DDL: kind, size, owner, row security and
/// how fresh the statistics are, then its comment.
fn info(details: &TableDetails, palette: &Palette) -> impl IntoElement {
    let about = &details.about;
    let kind = match about.shape {
        Shape::Plain => "table",
        Shape::Partitioned => "partitioned table",
        Shape::Foreign => "foreign table",
    };
    let counted = about.stats_since.map_or_else(
        || "never reset".to_owned(),
        |at| units::ago(now(), seconds(at)),
    );
    let facts = [
        ("TYPE", kind.to_owned()),
        (
            "ROWS",
            about.rows.map_or_else(
                || "not counted".to_owned(),
                |n| format!("~{}", units::compact(n)),
            ),
        ),
        ("TABLE SIZE", units::bytes(about.heap_bytes)),
        (
            "INDEX SIZE",
            format!(
                "{} · {}",
                units::bytes(about.index_bytes),
                details.indexes.len()
            ),
        ),
        ("TOAST", units::bytes(about.toast_bytes)),
        ("OWNER", about.owner.to_string()),
        (
            "ROW SECURITY",
            if details.row_security { "on" } else { "off" }.to_owned(),
        ),
        ("COUNTERS RESET", counted),
    ];
    div()
        .flex_none()
        .px(px(S6))
        .py(px(S3))
        .flex()
        .flex_col()
        .gap(px(S2))
        .bg(rgb(palette.work))
        .border_b_1()
        .border_color(rgb(palette.border))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_x(px(S6))
                .gap_y(px(S2))
                .children(facts.into_iter().map(|(label, value)| {
                    div()
                        .w(px(132.))
                        .child(
                            div()
                                .caption()
                                .semibold()
                                .text_color(rgb(palette.muted))
                                .child(label),
                        )
                        .child(div().mono().tabular().truncate().child(value))
                })),
        )
        .children(about.comment.as_ref().map(|comment| {
            div()
                .flex()
                .gap(px(S3))
                .body()
                .child(
                    div()
                        .caption()
                        .semibold()
                        .pt(px(2.))
                        .text_color(rgb(palette.muted))
                        .child("COMMENT"),
                )
                .child(div().min_w_0().child(comment.to_string()))
        }))
}

// ---- Cards ----

/// A white card on the tab's ground.
fn card(palette: &Palette) -> Div {
    div()
        .flex_none()
        .bg(rgb(palette.work))
        .border_1()
        .border_color(rgb(palette.border))
        .rounded(px(RADIUS_LARGE))
        .overflow_hidden()
}

/// A column of a card's table: fixed width or a share of what's left.
#[derive(Debug, Clone, Copy)]
struct Col {
    label: &'static str,
    width: Option<f32>,
    right: bool,
}

const fn fixed(label: &'static str, width: f32) -> Col {
    Col {
        label,
        width: Some(width),
        right: false,
    }
}

const fn grow(label: &'static str) -> Col {
    Col {
        label,
        width: None,
        right: false,
    }
}

const fn right(label: &'static str, width: f32) -> Col {
    Col {
        label,
        width: Some(width),
        right: true,
    }
}

fn cell(col: Col) -> Div {
    let d = div().min_w_0().overflow_hidden().flex().items_center();
    let d = match col.width {
        Some(width) => d.w(px(width)).flex_none(),
        None => d.flex_1(),
    };
    if col.right { d.justify_end() } else { d }
}

/// A card holding a table: a head row, a row per item, and a footnote
/// saying where the figures come from.
fn table_card(
    cols: &[Col],
    rows: Vec<Vec<AnyElement>>,
    note: Option<String>,
    palette: &Palette,
) -> AnyElement {
    let head = div()
        .h(px(CARD_HEAD))
        .px(px(S4))
        .flex()
        .items_center()
        .gap(px(S3))
        .small()
        .semibold()
        .text_color(rgb(palette.muted))
        .children(cols.iter().map(|col| cell(*col).child(col.label)));
    let rows = rows.into_iter().map(|cells| {
        div()
            .h(px(CARD_ROW))
            .px(px(S4))
            .flex()
            .items_center()
            .gap(px(S3))
            .border_t_1()
            .border_color(rgb(palette.line))
            .children(
                cols.iter()
                    .zip(cells)
                    .map(|(col, content)| cell(*col).child(content)),
            )
    });
    card(palette)
        .child(head)
        .children(rows)
        .children(note.map(|note| {
            div()
                .px(px(S4))
                .py(px(S2))
                .border_t_1()
                .border_color(rgb(palette.line))
                .caption()
                .text_color(rgb(palette.muted))
                .child(note)
        }))
        .into_any_element()
}

/// Code in a cell: a name, a type, a definition.
fn code(text: impl Into<SharedString>, ink: u32) -> AnyElement {
    div()
        .mono()
        .truncate()
        .text_color(rgb(ink))
        .child(text.into())
        .into_any_element()
}

/// Words in a cell.
fn words(text: impl Into<SharedString>, ink: u32) -> AnyElement {
    div()
        .body()
        .truncate()
        .text_color(rgb(ink))
        .child(text.into())
        .into_any_element()
}

/// A figure in a cell, one width per digit.
fn figure(text: impl Into<SharedString>, ink: u32) -> AnyElement {
    div()
        .mono()
        .tabular()
        .truncate()
        .text_color(rgb(ink))
        .child(text.into())
        .into_any_element()
}

/// Said instead of a table when there is nothing to list.
fn empty_card(title: String, words: &str, note: &str, palette: &Palette) -> AnyElement {
    card(palette)
        .p(px(S6))
        .flex()
        .flex_col()
        .gap(px(S2))
        .child(
            div()
                .title()
                .text_color(rgb(palette.work_text))
                .child(title),
        )
        .child(
            div()
                .body()
                .max_w(px(680.))
                .text_color(rgb(palette.muted))
                .child(words.to_owned()),
        )
        .child(
            div()
                .caption()
                .text_color(rgb(palette.muted))
                .child(note.to_owned()),
        )
        .into_any_element()
}

/// A check box and its label; the caller adds `on_click`.
fn check_box(
    id: impl Into<gpui::ElementId>,
    label: &'static str,
    on: bool,
    palette: &Palette,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .cursor_pointer()
        .body()
        .child(
            div()
                .size(px(14.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(RADIUS_SMALL))
                .when(on, |d| d.bg(rgb(palette.accent)))
                .when(!on, |d| {
                    d.bg(rgb(palette.work))
                        .border_1()
                        .border_color(rgb(palette.strong))
                })
                .when(on, |d| {
                    d.child(icon(Icon::Check, ICON_SMALL - 2., palette.on_accent))
                }),
        )
        .child(label)
}

// ---- Structure ----

/// A share of rows as people read it: "0 %", "0.3 %", "86 %".
fn percent(share: f32) -> String {
    let p = share * 100.;
    if p > 0. && p < 1. {
        format!("{p:.1} %")
    } else {
        format!("{p:.0} %")
    }
}

/// How many different values: "6", "2.7 M", "unique", "unique-ish".
fn distinct(value: Distinct) -> String {
    match value {
        Distinct::Count(n) if !n.is_finite() => "many".to_owned(),
        Distinct::Count(n) => format!("{:.0}", n.max(0.))
            .parse::<u64>()
            .map_or_else(|_| "many".to_owned(), units::compact),
        Distinct::Share(share) if share >= 0.999 => "unique".to_owned(),
        Distinct::Share(share) if share >= 0.5 => "unique-ish".to_owned(),
        Distinct::Share(share) => format!("{} of rows", percent(share)),
    }
}

fn structure(details: &TableDetails, palette: &Palette) -> Vec<AnyElement> {
    let cols = [
        fixed("#", 32.),
        fixed("Column", 190.),
        fixed("Type", 190.),
        fixed("Null", 44.),
        grow("Default"),
        right("Null %", 64.),
        right("Distinct", 88.),
        grow("Comment"),
    ];
    let rows = details
        .columns
        .iter()
        .enumerate()
        .map(|(at, column)| {
            let default = match &column.default {
                None => code("", palette.muted),
                Some(ColumnDefault::Expression(e)) => code(e.to_string(), palette.work_text),
                Some(ColumnDefault::Identity { always: true }) => {
                    code("generated always as identity", palette.muted)
                }
                Some(ColumnDefault::Identity { always: false }) => {
                    code("generated by default as identity", palette.muted)
                }
                Some(ColumnDefault::Generated(e)) => code(format!("generated: {e}"), palette.muted),
            };
            let comment = column.comment.as_ref().map_or_else(
                || {
                    details.reference_from(&column.name).map_or_else(
                        || words("", palette.muted),
                        |r| {
                            let other = r.other_columns.first().map_or("", |c| &**c);
                            words(format!("FK {}.{other}", r.table), palette.muted)
                        },
                    )
                },
                |c| words(c.to_string(), palette.work_text),
            );
            vec![
                figure((at + 1).to_string(), palette.muted),
                code(column.name.to_string(), palette.work_text),
                code(column.type_name.to_string(), palette.work_text),
                words(if column.nullable { "yes" } else { "no" }, palette.muted),
                default,
                figure(
                    column.null_fraction.map(percent).unwrap_or_default(),
                    palette.work_text,
                ),
                figure(
                    column.distinct.map(distinct).unwrap_or_default(),
                    palette.work_text,
                ),
                comment,
            ]
        })
        .collect();
    let columns = table_card(
        &cols,
        rows,
        Some(
            "From the catalog. Null % and distinct are the planner’s statistics from the last \
             ANALYZE, empty until the table is analysed; a distinct share that grows with the \
             table shows as “unique-ish”."
                .to_owned(),
        ),
        palette,
    );
    let constraints: Vec<Vec<AnyElement>> = details
        .constraints
        .iter()
        .filter(|c| c.kind != ConstraintKind::NotNull)
        .map(|c| {
            vec![
                code(c.name.to_string(), palette.work_text),
                words(c.kind.label(), palette.muted),
                code(c.definition.to_string(), palette.work_text),
            ]
        })
        .collect();
    let mut cards = vec![columns];
    if !constraints.is_empty() {
        cards.push(table_card(
            &[
                fixed("Constraint", 240.),
                fixed("Kind", 100.),
                grow("Definition"),
            ],
            constraints,
            None,
            palette,
        ));
    }
    cards
}

// ---- Indexes ----

fn indexes(details: &TableDetails, last_used: bool, palette: &Palette) -> Vec<AnyElement> {
    if details.indexes.is_empty() {
        return vec![empty_card(
            "No indexes".to_owned(),
            "Every query on this table reads all of it. That’s fine while it is small.",
            "From the catalog: no index is defined on this table.",
            palette,
        )];
    }
    let mut cols = vec![
        fixed("Index", 240.),
        grow("Definition"),
        right("Size", 80.),
        right("Scans", 80.),
    ];
    if last_used {
        cols.push(fixed("Last used", 130.));
    }
    let now = now();
    let rows = details
        .indexes
        .iter()
        .map(|index| {
            let kind = match index.kind {
                IndexKind::Plain => "",
                IndexKind::Unique => " · unique",
                IndexKind::Primary => " · primary key",
            };
            let invalid = if index.valid { "" } else { " · invalid" };
            let unused = index.scans == Some(0);
            let mut cells = vec![
                code(
                    index.name.to_string(),
                    if index.valid {
                        palette.work_text
                    } else {
                        palette.danger
                    },
                ),
                code(
                    format!("{}{kind}{invalid}", index.definition),
                    palette.muted,
                ),
                figure(units::bytes(index.bytes), palette.work_text),
                figure(
                    index.scans.map(units::compact).unwrap_or_default(),
                    if unused {
                        palette.warning
                    } else {
                        palette.work_text
                    },
                ),
            ];
            if last_used {
                cells.push(match index.last_used {
                    Some(at) => words(units::ago(now, seconds(at)), palette.work_text),
                    None if unused => words("never", palette.warning),
                    None => words("", palette.muted),
                });
            }
            cells
        })
        .collect();
    let since = details.about.stats_since.map_or_else(
        || "Scans are counted since the database’s statistics began (never reset).".to_owned(),
        |at| {
            format!(
                "Scans are counted since the database’s statistics were reset, {}.",
                units::ago(now, seconds(at))
            )
        },
    );
    let note = if last_used {
        since
    } else {
        format!("{since} This server doesn’t record when an index was last used.")
    };
    vec![table_card(&cols, rows, Some(note), palette)]
}

// ---- Relations ----

/// One foreign key at the far end: the other table, its columns, and
/// whether the referencing side is indexed.
fn reference_card(r: &Reference, outgoing: bool, palette: &Palette) -> Div {
    let (from, to) = if outgoing {
        (&r.columns, &r.other_columns)
    } else {
        (&r.other_columns, &r.columns)
    };
    let (word, ink) = if r.indexed {
        ("indexed", palette.ok)
    } else {
        ("no index", palette.warning)
    };
    div()
        .w(px(240.))
        .px(px(S3))
        .py(px(S2))
        .bg(rgb(palette.work))
        .border_1()
        .border_color(rgb(palette.border))
        .rounded(px(RADIUS_LARGE - 2.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(S2))
                .child(
                    div()
                        .mono()
                        .semibold()
                        .truncate()
                        .text_color(rgb(palette.work_text))
                        .child(r.table.to_string()),
                )
                .child(badge(word, ink)),
        )
        .child(
            div()
                .mono()
                .truncate()
                .text_color(rgb(palette.muted))
                .child(format!("{} → {}", from.join(", "), to.join(", "))),
        )
}

fn relations(name: &str, details: &TableDetails, palette: &Palette) -> AnyElement {
    if details.points_to.is_empty() && details.pointed_from.is_empty() {
        return empty_card(
            format!("{name} has no foreign keys either way"),
            "No foreign key points from it, and none points to it.",
            "From the catalog’s foreign key constraints.",
            palette,
        );
    }
    let side = |refs: &[Reference], outgoing: bool, heading: String| {
        div()
            .flex()
            .flex_col()
            .gap(px(S2))
            .children(refs.iter().map(|r| reference_card(r, outgoing, palette)))
            .child(
                div()
                    .pt(px(S1))
                    .caption()
                    .semibold()
                    .text_color(rgb(palette.muted))
                    .child(heading.to_uppercase()),
            )
    };
    let arrow = |shown: bool| {
        div()
            .w(px(S6))
            .flex_none()
            .body()
            .text_color(rgb(palette.muted))
            .when(shown, |d| d.child("→"))
    };
    let rows = details
        .about
        .rows
        .map_or_else(String::new, |n| format!("{} rows", units::compact(n)));
    card(palette)
        .p(px(S6))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(S4))
        .when(!details.points_to.is_empty(), |d| {
            d.child(side(&details.points_to, true, format!("{name} points to")))
                .child(arrow(true))
        })
        .child(
            div()
                .px(px(S4))
                .py(px(S3))
                .border_2()
                .border_color(rgb(palette.accent))
                .rounded(px(RADIUS_LARGE - 2.))
                .child(
                    div()
                        .mono()
                        .semibold()
                        .text_color(rgb(palette.work_text))
                        .child(name.to_owned()),
                )
                .child(div().small().text_color(rgb(palette.muted)).child(rows)),
        )
        .when(!details.pointed_from.is_empty(), |d| {
            d.child(arrow(false).child("←")).child(side(
                &details.pointed_from,
                false,
                format!("point to {name}"),
            ))
        })
        .into_any_element()
}

// ---- Triggers, policies, grants ----

fn triggers(name: &str, details: &TableDetails, palette: &Palette) -> AnyElement {
    if details.triggers.is_empty() {
        return empty_card(
            format!("No triggers on {name}"),
            "Nothing runs when its rows change, beyond the statement itself.",
            "From the catalog: internal triggers (those behind foreign keys) are left out.",
            palette,
        );
    }
    let rows = details
        .triggers
        .iter()
        .map(|t| {
            let (state, ink) = match t.state {
                TriggerState::Enabled => ("enabled", palette.muted),
                TriggerState::Disabled => ("disabled", palette.warning),
                TriggerState::Replica => ("replica only", palette.muted),
                TriggerState::Always => ("always", palette.muted),
            };
            vec![
                code(t.name.to_string(), palette.work_text),
                words(t.when.to_string(), palette.work_text),
                code(t.calls.to_string(), palette.work_text),
                words(state, ink),
            ]
        })
        .collect();
    table_card(
        &[
            fixed("Trigger", 220.),
            fixed("When", 220.),
            grow("Calls"),
            fixed("State", 100.),
        ],
        rows,
        Some(
            "A disabled trigger doesn’t fire; a replica-only one fires only while replicating."
                .to_owned(),
        ),
        palette,
    )
}

fn policies(name: &str, details: &TableDetails, palette: &Palette) -> AnyElement {
    if details.policies.is_empty() {
        return if details.row_security {
            empty_card(
                format!("Row-level security is on for {name}, with no policies"),
                "Only the owner and roles that bypass row security see any rows. Every other \
                 role sees an empty table until a policy lets it in.",
                "From the catalog: row security is enabled and no policy is defined.",
                palette,
            )
        } else {
            empty_card(
                format!("Row-level security is off for {name}"),
                "Every role with SELECT sees every row. That’s normal for a service table. If \
                 you turn it on with no policies, everyone except the owner and roles that \
                 bypass it sees nothing, so add a policy first.",
                "From the catalog: row security is off and no policy is defined.",
                palette,
            )
        };
    }
    let rows = details
        .policies
        .iter()
        .map(|p| {
            let roles: Vec<&str> = p.roles.iter().map(|r| &**r).collect();
            vec![
                code(p.name.to_string(), palette.work_text),
                words(p.command.to_string(), palette.work_text),
                words(
                    if p.permissive {
                        "permissive"
                    } else {
                        "restrictive"
                    },
                    palette.muted,
                ),
                words(roles.join(", "), palette.work_text),
                code(
                    p.using.as_deref().unwrap_or("").to_owned(),
                    palette.work_text,
                ),
                code(
                    p.check.as_deref().unwrap_or("").to_owned(),
                    palette.work_text,
                ),
            ]
        })
        .collect();
    let note = if details.row_security {
        "Row-level security is on: permissive policies are or’ed, restrictive ones and’ed."
    } else {
        "Row-level security is off, so these policies don’t apply until it is turned on."
    };
    table_card(
        &[
            fixed("Policy", 180.),
            fixed("Command", 80.),
            fixed("Kind", 90.),
            fixed("Roles", 150.),
            grow("Using"),
            grow("With check"),
        ],
        rows,
        Some(note.to_owned()),
        palette,
    )
}

fn grants(details: &TableDetails, palette: &Palette) -> AnyElement {
    let mut cols = vec![fixed("Role", 200.)];
    cols.extend(Privileges::SHOWN.iter().map(|(_, label)| fixed(label, 64.)));
    cols.push(grow("Login roles that get it"));
    let rows = details
        .grants
        .iter()
        .map(|g| {
            let role = if g.owner {
                format!("{} (owner)", g.role)
            } else if &*g.role == "PUBLIC" {
                "PUBLIC (everyone)".to_owned()
            } else {
                g.role.to_string()
            };
            let mut cells = vec![code(role, palette.work_text)];
            cells.extend(Privileges::SHOWN.iter().map(|(privilege, _)| {
                if g.privileges.has(*privilege) {
                    icon(Icon::Check, ICON_SMALL, palette.ok).into_any_element()
                } else {
                    words("·", palette.muted)
                }
            }));
            let logins: Vec<&str> = g.logins.iter().map(|l| &**l).collect();
            cells.push(words(logins.join(", "), palette.work_text));
            cells
        })
        .collect();
    table_card(
        &cols,
        rows,
        Some(format!(
            "Granted directly on the table; logins get them by being, or belonging to, the \
             role. Owner: {}.",
            details.about.owner
        )),
        palette,
    )
}

#[cfg(test)]
mod tests {
    use super::{Sub, distinct, percent};
    use sequelizer_engine::Distinct;

    #[test]
    fn shares_and_distinct_values_read_as_the_board_writes_them() {
        assert_eq!(percent(0.0), "0 %");
        assert_eq!(percent(0.003), "0.3 %");
        assert_eq!(percent(0.86), "86 %");
        assert_eq!(distinct(Distinct::Count(6.)), "6");
        assert_eq!(distinct(Distinct::Count(2_700_000.)), "2.7 M");
        assert_eq!(distinct(Distinct::Share(1.)), "unique");
        assert_eq!(distinct(Distinct::Share(0.8)), "unique-ish");
        assert_eq!(distinct(Distinct::Share(0.2)), "20 % of rows");
        // A count that isn't a number says so rather than failing.
        assert_eq!(distinct(Distinct::Count(f64::NAN)), "many");
    }

    #[test]
    fn each_sub_tab_is_named_by_its_first_word() {
        assert_eq!(Sub::named("Indexes"), Some(Sub::Indexes));
        assert_eq!(Sub::named("indexes"), Some(Sub::Indexes));
        assert_eq!(Sub::named("ddl"), Some(Sub::Ddl));
        assert_eq!(Sub::named("Info"), Some(Sub::Ddl));
        assert_eq!(Sub::named("nothing"), None);
    }
}
