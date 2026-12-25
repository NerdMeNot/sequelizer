//! Files: how a lake's table lies in storage, on the table's page.

use gpui::{
    AnyElement, Context, IntoElement, ParentElement, Render, SharedString, Styled, Task, Window,
    div, prelude::*, px, rgb,
};

use crate::db::{Connection, Files};
use crate::motion::soon;
use crate::shell::flat::{code, figure, fixed, flat_table, grow, nothing, right};
use crate::shell::monitor::figure_card;
use crate::theme::size::{PAGE, S3};
use crate::theme::{self, Palette};
use crate::units::{bytes, count, grouped};

pub(in crate::shell) struct TableFiles {
    schema: Box<str>,
    name: Box<str>,
    read: Option<Files>,
    failed: Option<SharedString>,
    reading: Option<Task<()>>,
}

impl TableFiles {
    pub(in crate::shell) const fn new(schema: Box<str>, name: Box<str>) -> Self {
        Self {
            schema,
            name,
            read: None,
            failed: None,
            reading: None,
        }
    }

    pub(in crate::shell) fn read_on(&mut self, connection: &Connection, cx: &mut Context<Self>) {
        let asking = connection.files(&self.schema, &self.name);
        self.reading = Some(cx.spawn(async move |view, cx| {
            let read = asking.await;
            view.update(cx, |view, cx| {
                view.reading = None;
                match read {
                    Ok(read) => {
                        view.read = Some(read);
                        view.failed = None;
                    }
                    Err(error) => view.failed = Some(error.to_string().into()),
                }
                cx.notify();
            })
            // The window closed meanwhile.
            .ok();
        }));
        cx.notify();
    }

    fn body(files: &Files, palette: &Palette) -> Vec<AnyElement> {
        if files.count == 0 {
            return vec![nothing(
                "No files yet".to_owned(),
                "A lake keeps small changes in its catalog, and writes them to files once there are enough.",
                palette,
            )];
        }
        let average = files.bytes / files.count.max(1);
        let split = if files.partitions.is_empty() {
            "Not split".to_owned()
        } else {
            files.partitions.join(", ")
        };
        let ink = palette.work_text;
        let cards = div()
            .flex()
            .gap(px(S3))
            .child(figure_card(
                "In storage",
                bytes(files.bytes),
                format!("in {}", count(files.count, "file", "files")),
                ink,
                palette,
            ))
            .child(figure_card(
                "A file, on average",
                bytes(average),
                if files.small > 1 {
                    format!("{} are small", grouped(files.small))
                } else {
                    String::new()
                },
                ink,
                palette,
            ))
            .child(figure_card(
                "Deleted, still in files",
                grouped(files.deleted_rows),
                "rows",
                ink,
                palette,
            ));
        let split = div()
            .text_color(rgb(palette.muted))
            .child(if files.partitions.is_empty() {
                "Its files aren’t split by any column.".to_owned()
            } else {
                format!("Its files are split by {split}: a question about one part reads only that part.")
            });
        vec![
            cards.into_any_element(),
            split.into_any_element(),
            Self::list(files, palette),
        ]
    }

    fn list(files: &Files, palette: &Palette) -> AnyElement {
        let ink = palette.work_text;
        let parted = files.listed.iter().any(|file| file.partition.is_some());
        let mut cols = vec![grow("file")];
        if parted {
            cols.push(fixed("part", 180.));
        }
        cols.extend([
            right("rows", 100.),
            right("deleted", 90.),
            right("size", 90.),
            right("since", 80.),
        ]);
        let rows = files
            .listed
            .iter()
            .map(|file| {
                let name = file.path.rsplit('/').next().unwrap_or(&file.path);
                let mut cells = vec![code(name.to_owned(), ink)];
                if parted {
                    let part = file.partition.as_deref().unwrap_or_default();
                    cells.push(code(part.to_owned(), palette.muted));
                }
                cells.extend([
                    figure(grouped(file.rows), ink),
                    figure(
                        if file.deleted == 0 {
                            String::new()
                        } else {
                            grouped(file.deleted)
                        },
                        palette.warning,
                    ),
                    figure(bytes(file.bytes), ink),
                    figure(format!("#{}", file.since), palette.muted),
                ]);
                cells
            })
            .collect();
        let listed = u64::try_from(files.listed.len()).unwrap_or(u64::MAX);
        let note = (listed < files.count).then(|| {
            format!(
                "The newest {} of {}.",
                grouped(listed),
                count(files.count, "file", "files")
            )
        });
        flat_table(&cols, rows, note, palette)
    }
}

impl Render for TableFiles {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let body = match (&self.read, &self.failed) {
            (Some(files), _) => Self::body(files, palette),
            // A cheap reference to the text.
            (None, Some(why)) => vec![
                div()
                    .text_color(rgb(palette.danger))
                    .child(why.clone())
                    .into_any_element(),
            ],
            (None, None) => vec![
                soon(
                    "reading-files",
                    div().text_color(rgb(palette.muted)).child("Reading…"),
                )
                .into_any_element(),
            ],
        };
        div()
            .id("table-files")
            .size_full()
            .overflow_y_scroll()
            .px(px(PAGE))
            .py(px(S3))
            .flex()
            .flex_col()
            .gap(px(S3))
            .children(body)
    }
}
