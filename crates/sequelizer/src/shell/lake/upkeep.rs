//! Upkeep: what the lake takes up in storage, and what would make it
//! smaller or quicker to read, each a statement for Query.

use gpui::{
    AnyElement, Context, Div, EventEmitter, IntoElement, ParentElement, Render, SharedString,
    Styled, Task, Window, div, prelude::*, px, rgb,
};

use super::LakeEvent;
use crate::db::{Connection, Tidy, Upkeep};
use crate::motion::{Refresh, soon};
use crate::shell::monitor::figure_card;
use crate::shell::optimise::page::page;
use crate::theme::size::{HAIR, S2, S3};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::Button;
use crate::units::{ago, bytes, count};

/// Snapshots older than this are worth letting go of, in milliseconds:
/// what `Tidy::Expire` lets go of.
const MONTH_MS: i64 = 30 * 86_400_000;

#[derive(Default)]
pub(super) struct Tidying {
    connection: Option<Connection>,
    read: Option<Upkeep>,
    failed: Option<SharedString>,
    reading: Option<Task<()>>,
}

impl EventEmitter<LakeEvent> for Tidying {}

/// A job, whether the lake would gain from it now, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Job {
    tidy: Tidy,
    title: &'static str,
    why: String,
    worth: bool,
}

/// The jobs, those worth doing now first.
fn jobs(found: &Upkeep, now_ms: i64) -> Vec<Job> {
    let old = found
        .oldest_ms
        .is_some_and(|oldest| now_ms - oldest > MONTH_MS);
    let mut jobs = vec![
        Job {
            tidy: Tidy::Merge,
            title: "Merge small files",
            why: if found.small_files > 0 {
                format!(
                    "{} could be fewer, larger ones, which are quicker to read. Rows stay the same.",
                    count(found.small_files, "small file", "small files")
                )
            } else {
                "No table has small files to merge.".to_owned()
            },
            worth: found.small_files > 0,
        },
        Job {
            tidy: Tidy::Rewrite,
            title: "Write files without their deleted rows",
            why: if found.deleted_rows > 0 {
                format!(
                    "{} still in their files, skipped at each read.",
                    count(found.deleted_rows, "deleted row is", "deleted rows are")
                )
            } else {
                "No file holds deleted rows.".to_owned()
            },
            worth: found.deleted_rows > 0,
        },
        Job {
            tidy: Tidy::Expire,
            title: "Let go of snapshots older than a month",
            why: if old {
                format!(
                    "Only older snapshots need {} ({}). Once let go of, a table can’t be read as it was then.",
                    count(found.old_files, "file", "files"),
                    bytes(found.old_bytes)
                )
            } else {
                "None is that old yet.".to_owned()
            },
            worth: old && found.old_files > 0,
        },
        Job {
            tidy: Tidy::Clean,
            title: "Remove files nothing needs",
            why: if found.waiting > 0 {
                format!(
                    "{} to be removed from storage.",
                    count(found.waiting, "file waits", "files wait")
                )
            } else {
                "No file waits to be removed.".to_owned()
            },
            worth: found.waiting > 0,
        },
        Job {
            tidy: Tidy::Flush,
            title: "Write rows kept in the catalog to files",
            why: "Small changes are kept in the catalog until written out. Other tools reading the files see them only then.".to_owned(),
            worth: false,
        },
    ];
    // Stable: each half keeps its order.
    jobs.sort_by_key(|job| !job.worth);
    jobs
}

impl Tidying {
    pub(super) fn set(&mut self, connection: &Connection) {
        *self = Self {
            connection: Some(connection.clone()), // a handle on its queue
            ..Self::default()
        };
    }

    pub(super) const fn is_read(&self) -> bool {
        self.read.is_some() || self.failed.is_some()
    }

    pub(super) fn read_again(&mut self, cx: &mut Context<Self>) {
        let Some(connection) = &self.connection else {
            return;
        };
        let asking = connection.upkeep();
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

    fn figures(found: &Upkeep, palette: &Palette) -> Div {
        let now = u64::try_from(crate::shell::optimise::now()).unwrap_or_default();
        let since = found
            .oldest_ms
            .and_then(|at| u64::try_from(at / 1000).ok())
            .map_or_else(String::new, |at| format!("the oldest {}", ago(now, at)));
        let card = |name: &'static str, figure: String, of: String| {
            figure_card(name, figure, of, palette.work_text, palette)
        };
        div()
            .flex()
            .gap(px(S3))
            .child(card(
                "In storage",
                bytes(found.bytes),
                format!("in {}", count(found.files, "file", "files")),
            ))
            .child(card("Snapshots", found.snapshots.to_string(), since))
            .child(card(
                "Kept only for history",
                bytes(found.old_bytes),
                format!("in {}", count(found.old_files, "file", "files")),
            ))
    }

    fn jobs(&self, found: &Upkeep, palette: &Palette, cx: &Context<Self>) -> Div {
        let lake = self
            .connection
            .as_ref()
            .and_then(Connection::lake)
            .unwrap_or_default();
        let rows = jobs(found, crate::shell::optimise::now() * 1000)
            .into_iter()
            .map(|job| {
                let sql = job.tidy.sql(lake);
                let id = SharedString::from(format!("tidy-{:?}", job.tidy));
                div()
                    .py(px(S3))
                    .border_b_1()
                    .border_color(rgb(palette.line))
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(HAIR))
                            .child(
                                div()
                                    .when(job.worth, theme::ty::Type::medium)
                                    .when(!job.worth, |d| d.text_color(rgb(palette.muted)))
                                    .child(job.title),
                            )
                            .child(div().small().text_color(rgb(palette.muted)).child(job.why)),
                    )
                    .child(
                        Button::new(id, "Open in Query")
                            .render(palette)
                            // May be pressed again.
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(LakeEvent::Sql(sql.clone()));
                            })),
                    )
            });
        div().flex().flex_col().children(rows)
    }
}

impl Render for Tidying {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let body: Vec<AnyElement> = match (&self.read, &self.failed) {
            (Some(found), _) => vec![
                Self::figures(found, palette).into_any_element(),
                self.jobs(found, palette, cx).into_any_element(),
            ],
            // A cheap reference to the text.
            (None, Some(why)) => vec![
                div()
                    .text_color(rgb(palette.danger))
                    .child(why.clone())
                    .into_any_element(),
            ],
            (None, None) => vec![
                soon(
                    "reading-upkeep",
                    div().text_color(rgb(palette.muted)).child("Reading…"),
                )
                .into_any_element(),
            ],
        };
        let said = self.read.as_ref().map_or_else(String::new, |found| {
            format!("Its files are in {}", found.data_path)
        });
        let refresh = Refresh::new("refresh-upkeep", "Read it again")
            .busy(self.reading.is_some())
            .on_click(cx.listener(|view, _, _, cx| view.read_again(cx)))
            .into_any_element();
        page(
            "lake-upkeep-page",
            "Upkeep",
            said,
            vec![refresh],
            body,
            palette,
        )
        .gap(px(S2))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_worth_doing_comes_first_and_says_why() {
        let quiet = Upkeep::default();
        assert!(jobs(&quiet, 0).iter().all(|job| !job.worth));
        let found = Upkeep {
            oldest_ms: Some(0),
            old_files: 3,
            old_bytes: 1024,
            deleted_rows: 1,
            ..quiet
        };
        let all = jobs(&found, MONTH_MS + 1);
        let worth: Vec<Tidy> = all.iter().filter(|j| j.worth).map(|j| j.tidy).collect();
        assert_eq!(worth, [Tidy::Rewrite, Tidy::Expire]);
        assert!(all[0].worth && all[0].why.starts_with("1 deleted row is"));
        // A month to the day isn't older than a month.
        assert!(
            !jobs(&found, MONTH_MS)
                .iter()
                .any(|j| j.tidy == Tidy::Expire && j.worth)
        );
    }
}
