//! "Save as a question": its name, what it answers, what changes in SQL
//! that came from elsewhere, and its folder. The same box renames one or
//! moves it. The window shows it over whichever page asked.

use std::ops::Range;

use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    ParentElement, Render, Styled, Subscription, Window, div, prelude::*, px, rgb,
};
use sequelizer_context::ask::period::Day;
use sequelizer_engine::chart::Look;
use sequelizer_engine::question::{Accepts, Asks, Blank, CameFrom};
use sequelizer_sql::blanks;
use sequelizer_store::{NewQuestion, Question};

use super::Close;
use super::look::labelled;
use super::sheet::Sheet;
use crate::assets::Icon;
use crate::editor::Source;
use crate::field::{FieldEvent, TextField};
use crate::theme::size::{RADIUS, RADIUS_LARGE, S1, S2, S3, S4, TIGHT};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, icon, popover_shadow, segmented};
use crate::units;

pub(in crate::shell) enum QuestionSheetEvent {
    Save(Box<NewQuestion>),
    Tell {
        id: i64,
        name: Box<str>,
        answers: Box<str>,
        folder: Box<str>,
    },
    Closed,
}

/// SQL from elsewhere, to keep as a question.
pub(in crate::shell) struct Found<'a> {
    pub sql: &'a str,
    pub name: &'a str,
    pub came: CameFrom,
    pub look: Look,
}

/// A value in the SQL that could be asked for instead.
struct Change {
    range: Range<usize>,
    name: String,
    /// As the SQL has it.
    literal: Box<str>,
    asked: bool,
}

/// What is being kept.
enum What {
    New(Box<NewQuestion>, Vec<Change>),
    Told(i64),
}

pub(in crate::shell) struct QuestionSheet {
    focus: FocusHandle,
    what: What,
    name: Entity<TextField>,
    answers: Entity<TextField>,
    folders: Vec<(Box<str>, usize)>,
    folder: Box<str>,
    /// Naming a new folder.
    naming: Option<Entity<TextField>>,
    source: Source,
    _events: [Subscription; 2],
}

impl EventEmitter<QuestionSheetEvent> for QuestionSheet {}

impl Focusable for QuestionSheet {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

impl QuestionSheet {
    fn with(
        what: What,
        (name, answers, folder): (&str, &str, &str),
        folders: Vec<(Box<str>, usize)>,
        source: Source,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx.new(|cx| TextField::new(name, cx).with_placeholder("Refunds per week"));
        let answers = cx.new(|cx| {
            TextField::new(answers, cx).with_placeholder("How many refunds were paid each week.")
        });
        let events = [&name, &answers].map(|field| {
            cx.subscribe(field, |sheet: &mut Self, _, event: &FieldEvent, cx| {
                if let FieldEvent::Submit = event {
                    sheet.save(cx);
                }
                cx.notify();
            })
        });
        name.read(cx).focus_handle(cx).focus(window, cx);
        Self {
            focus: cx.focus_handle(),
            what,
            name,
            answers,
            folders,
            folder: folder.into(),
            naming: None,
            source,
            _events: events,
        }
    }

    /// For a question made in Questions, its filters already its own.
    pub(in crate::shell) fn new(
        new: Box<NewQuestion>,
        folders: Vec<(Box<str>, usize)>,
        source: Source,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (name, answers) = (new.name.clone(), new.answers.clone()); // typed over in the boxes
        let folder = new.folder.clone();
        Self::with(
            What::New(new, Vec::new()),
            (&name, &answers, &folder),
            folders,
            source,
            window,
            cx,
        )
    }

    /// For SQL from Query or a conversation: the values written in it are
    /// offered as filters.
    pub(in crate::shell) fn of_sql(
        found: Found<'_>,
        folders: Vec<(Box<str>, usize)>,
        source: Source,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let Found {
            sql,
            name,
            came,
            look,
        } = found;
        let sql = sql.trim().trim_end_matches(';').trim_end();
        let changes = changes(sql, &source);
        let new = NewQuestion {
            came,
            look,
            asks: Asks {
                sql: sql.into(),
                ..Asks::default()
            },
            ..NewQuestion::default()
        };
        Self::with(
            What::New(Box::new(new), changes),
            (name, "", ""),
            folders,
            source,
            window,
            cx,
        )
    }

    /// To rename `question`, say what it answers, or move it.
    pub(in crate::shell) fn tell(
        question: &Question,
        folders: Vec<(Box<str>, usize)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with(
            What::Told(question.id),
            (&question.name, &question.answers, &question.folder),
            folders,
            Source::default(),
            window,
            cx,
        )
    }

    fn save(&self, cx: &mut Context<Self>) {
        let name: Box<str> = self.name.read(cx).text().trim().into();
        if name.is_empty() {
            return;
        }
        let answers: Box<str> = self.answers.read(cx).text().trim().into();
        let folder: Box<str> = match &self.naming {
            Some(field) => field.read(cx).text().trim().into(),
            None => self.folder.clone(), // the sheet may be saved again if it fails
        };
        cx.emit(match &self.what {
            What::Told(id) => QuestionSheetEvent::Tell {
                id: *id,
                name,
                answers,
                folder,
            },
            What::New(new, changes) => {
                let asks = if changes.is_empty() {
                    new.asks.clone()
                } else {
                    asked(&new.asks.sql, changes, &self.source)
                };
                let asks = if asks.blanks.is_empty() && asks.built.is_none() {
                    // SQL that already has blanks of its own.
                    read(&asks.sql, &self.source)
                } else {
                    asks
                };
                QuestionSheetEvent::Save(Box::new(NewQuestion {
                    name,
                    answers,
                    folder,
                    came: new.came.clone(),
                    look: new.look.clone(),
                    asks,
                }))
            }
        });
    }

    fn pick_folder(&mut self, folder: Box<str>, cx: &mut Context<Self>) {
        // Pressed again, it is in none.
        self.folder = if self.folder == folder {
            Box::default()
        } else {
            folder
        };
        self.naming = None;
        cx.notify();
    }

    fn name_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = cx.new(|cx| TextField::new("", cx).with_placeholder("Returns"));
        field.read(cx).focus_handle(cx).focus(window, cx);
        self.folder = Box::default();
        self.naming = Some(field);
        cx.notify();
    }

    // ---- Drawing ----

    fn folder_cards(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let card = |id: gpui::ElementId, on: bool| {
            div()
                .id(id)
                .w(px(128.))
                .h(px(52.))
                .px(px(S3))
                .flex()
                .flex_col()
                .justify_center()
                .rounded(px(RADIUS))
                .border_1()
                .border_color(rgb(if on { palette.accent } else { palette.border }))
                .when(on, |d| d.bg(rgb(palette.chip)))
                .cursor_pointer()
                .when(!on, |d| d.hover(|s| s.bg(rgb(palette.hover))))
        };
        let quiet = palette.muted;
        div()
            .id("sheet-folders")
            .max_h(px(180.))
            .overflow_y_scroll()
            .flex()
            .flex_wrap()
            .gap(px(S2))
            .children(self.folders.iter().enumerate().map(|(at, (name, count))| {
                let on = self.naming.is_none() && self.folder == *name;
                let count = u64::try_from(*count).unwrap_or(u64::MAX);
                // The press's own copy of the name.
                let picked = name.clone();
                card(("folder", at).into(), on)
                    .child(div().medium().truncate().child(name.to_string()))
                    .child(div().small().text_color(rgb(quiet)).child(units::count(
                        count,
                        "question",
                        "questions",
                    )))
                    .on_click(cx.listener(move |sheet, _, _, cx| {
                        sheet.pick_folder(picked.clone(), cx); // it can be pressed again
                    }))
            }))
            .child(
                card("folder-new".into(), self.naming.is_some())
                    .debug_selector(|| "folder-new".to_owned())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(TIGHT))
                            .text_color(rgb(quiet))
                            .child(icon(Icon::Plus, 12., quiet))
                            .child("New folder"),
                    )
                    .on_click(cx.listener(|sheet, _, window, cx| sheet.name_folder(window, cx))),
            )
            .into_any_element()
    }

    fn change_rows(changes: &[Change], palette: &Palette, cx: &Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(div().medium().child("What changes"))
            .child(
                div()
                    .id("sheet-changes")
                    .max_h(px(180.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(S2))
                    .children(changes.iter().enumerate().map(|(at, change)| {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(S2))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .mono()
                                    .text_color(rgb(palette.code.string))
                                    .child(change.literal.to_string()),
                            )
                            .child(if change.asked { "becomes" } else { "stays" })
                            .children(change.asked.then(|| {
                                div()
                                    .flex_none()
                                    .mono()
                                    .text_color(rgb(palette.accent))
                                    .child(format!(":{}", change.name))
                            }))
                            .child(div().flex_1())
                            .child(segmented(
                                palette,
                                ("change", at),
                                [(true, "Filter", None), (false, "Keep fixed", None)],
                                change.asked,
                                cx,
                                move |sheet: &mut Self, asked, _, cx| {
                                    if let What::New(_, changes) = &mut sheet.what
                                        && let Some(change) = changes.get_mut(at)
                                    {
                                        change.asked = asked;
                                    }
                                    cx.notify();
                                },
                            ))
                    })),
            )
            .into_any_element()
    }
}

/// The values in `sql` that could be asked for, each a filter unless the
/// person keeps it.
fn changes(sql: &str, source: &Source) -> Vec<Change> {
    let path: Vec<&str> = source.search_path.iter().map(|s| &**s).collect();
    blanks::could_change(source.dialect, sql, &source.catalog, &path)
        .into_iter()
        .filter_map(|(range, name)| {
            let literal = sql.get(Range::clone(&range))?;
            Some(Change {
                range,
                name,
                literal: literal.into(),
                asked: true,
            })
        })
        .collect()
}

/// `sql` with the changes asked for as filters, each starting at the value
/// it had.
fn asked(sql: &str, changes: &[Change], source: &Source) -> Asks {
    let wanted: Vec<(Range<usize>, String)> = changes
        .iter()
        .filter(|change| change.asked)
        // The SQL's own copies of the names.
        .map(|change| (Range::clone(&change.range), change.name.clone()))
        .collect();
    let asks = read(&blanks::with_names(sql, &wanted), source);
    let blanks = asks
        .blanks
        .into_iter()
        .map(|blank| {
            let change = changes.iter().find(|c| c.asked && c.name == *blank.name);
            match change {
                Some(change) => started(blank, &change.literal),
                None => blank,
            }
        })
        .collect();
    Asks { blanks, ..asks }
}

/// `blank` starting at `literal`, read as what it is: a time of day too
/// exact for a date is text.
fn started(blank: Blank, literal: &str) -> Blank {
    let value = literal
        .split_once('\'')
        .and_then(|(_, rest)| rest.strip_suffix('\''))
        .map_or_else(|| literal.to_owned(), |inside| inside.replace("''", "'"));
    let accepts = match blank.accepts {
        Accepts::Date if Day::said(&value, super::today()).is_none() => Accepts::Text,
        accepts => accepts,
    };
    Blank {
        accepts,
        starts: value.into(),
        ..blank
    }
}

/// `sql` with the filters already named in it.
fn read(sql: &str, source: &Source) -> Asks {
    let path: Vec<&str> = source.search_path.iter().map(|s| &**s).collect();
    let asks = Asks {
        sql: sql.into(),
        ..Asks::default()
    };
    let mut sheet = Sheet::new(asks, Look::default());
    sheet.read_blanks(source.dialect, &source.catalog, &path);
    sheet.asks
}

impl Render for QuestionSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let named = !self.name.read(cx).text().trim().is_empty();
        let (title, changes, filters) = match &self.what {
            What::Told(_) => ("Rename or move", None, None),
            What::New(new, changes) => (
                "Save as a question",
                (!changes.is_empty()).then(|| Self::change_rows(changes, palette, cx)),
                (!new.asks.blanks.is_empty()).then(|| {
                    let blanks: Vec<String> = new
                        .asks
                        .blanks
                        .iter()
                        .map(|blank| format!(":{}", blank.name))
                        .collect();
                    div()
                        .flex()
                        .gap(px(S2))
                        .text_color(rgb(palette.muted))
                        .child("Filters:")
                        .child(
                            div()
                                .mono()
                                .text_color(rgb(palette.accent))
                                .child(blanks.join(" ")),
                        )
                }),
            ),
        };
        div()
            .id("question-sheet")
            .key_context("Questions")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(QuestionSheetEvent::Closed)))
            .occlude()
            .w(px(468.))
            .p(px(S4 + S1))
            .flex()
            .flex_col()
            .gap(px(S4))
            .rounded(px(RADIUS_LARGE))
            .bg(rgb(palette.work))
            .shadow(popover_shadow(palette))
            .text_color(rgb(palette.work_text))
            .body()
            .child(div().title().child(title))
            .child(labelled("Name", &self.name))
            .child(labelled("What it answers", &self.answers))
            .children(changes)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S2))
                    .child(div().medium().child("Folder"))
                    .child(self.folder_cards(palette, cx))
                    // An entity handle is a cheap reference.
                    .children(self.naming.clone()),
            )
            .children(filters)
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(S2))
                    .child(
                        Button::new("sheet-cancel", "Cancel")
                            .kind(Kind::Quiet)
                            .render(palette)
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(QuestionSheetEvent::Closed);
                            })),
                    )
                    .child(
                        Button::new("sheet-save", "Save")
                            .kind(Kind::Primary)
                            .disabled(!named)
                            .render(palette)
                            .debug_selector(|| "sheet-save".to_owned())
                            .on_click(cx.listener(|sheet, _, _, cx| sheet.save(cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use sequelizer_context::{Catalog, Column, Name, Table};
    use sequelizer_engine::question::Accepts;

    use super::{asked, changes};
    use crate::editor::Source;

    fn source() -> Source {
        let orders = Table::new(
            Name::new("sales", "orders"),
            vec![
                Column::new("placed_at", "timestamp with time zone"),
                Column::new("country", "text"),
            ],
        );
        Source {
            catalog: Arc::new(Catalog::new(vec![orders])),
            search_path: vec!["public".into()],
            ..Source::default()
        }
    }

    #[test]
    fn values_kept_as_filters_start_where_they_were() {
        let sql = "SELECT count(*) FROM sales.orders \
                   WHERE placed_at >= '2026-12-01' AND country = 'DE'";
        let source = source();
        let mut found = changes(sql, &source);
        assert_eq!(found.len(), 2);
        found[1].asked = false;
        let asks = asked(sql, &found, &source);
        assert_eq!(
            &*asks.sql,
            "SELECT count(*) FROM sales.orders WHERE placed_at >= :since AND country = 'DE'"
        );
        assert_eq!(asks.blanks.len(), 1);
        assert_eq!(asks.blanks[0].accepts, Accepts::Date);
        assert_eq!(&*asks.blanks[0].starts, "2026-12-01");
    }

    #[test]
    fn a_time_of_day_is_kept_whole() {
        let sql = "SELECT 1 FROM sales.orders WHERE placed_at >= '2026-12-01 10:30'";
        let source = source();
        let asks = asked(sql, &changes(sql, &source), &source);
        assert_eq!(asks.blanks[0].accepts, Accepts::Text);
        assert_eq!(&*asks.blanks[0].starts, "2026-12-01 10:30");
    }
}
