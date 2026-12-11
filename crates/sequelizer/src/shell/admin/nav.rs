//! Admin's list beside the rail, where Work shows the explorer (the Nav
//! board's Admin list): its pages, each with what is known to need doing
//! there, and the login Admin is signed in as. The marks come only from
//! reads a page has already made: the list itself reads nothing.

use gpui::{Context, Div, ParentElement, SharedString, Styled, div, prelude::*, px, rgb};

use super::{AdminView, Page, Read};
use crate::theme::Palette;
use crate::theme::size::{LIST, S1, S2, S3};
use crate::theme::ty::Type as _;

/// A row's height: the explorer's rhythm.
const ROW: f32 = 30.;

/// Every page, in the list's order, with its name.
const PAGES: [(Page, &str); 7] = [
    (Page::Overview, "Overview"),
    (Page::Health, "Health"),
    (Page::Sessions, "Sessions and locks"),
    (Page::Maintenance, "Maintenance"),
    (Page::Settings, "Server settings"),
    (Page::Roles, "Roles and access"),
    (Page::Access, "This login's access"),
];

impl AdminView {
    /// The list beside the rail: Admin's pages and who it is signed in as.
    pub(super) fn nav(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let rows = PAGES.iter().map(|&(page, name)| {
            let on = self.page == page;
            let mark = self.mark(page, palette);
            div()
                .id(SharedString::from(format!("admin-nav-{name}")))
                .debug_selector(move || format!("admin-nav-{name}"))
                .h(px(ROW))
                .mx(px(S2))
                .px(px(S2))
                .flex()
                .items_center()
                .gap(px(S2))
                .rounded(px(4.))
                .cursor_pointer()
                .when(on, |d| {
                    // The explorer's highlight, so a section's list reads alike.
                    d.bg(rgb(palette.chip))
                        .semibold()
                        .text_color(rgb(palette.tree_text))
                })
                .when(!on, |d| {
                    d.text_color(rgb(palette.tree_text))
                        .hover(|s| s.bg(rgb(palette.hover_side)))
                })
                .child(div().flex_1().min_w_0().truncate().child(name))
                .children(mark.map(|(text, ink)| crate::ui::badge(text, ink)))
                .on_click(cx.listener(move |view, _, _, cx| view.show(page, cx)))
        });
        let who = self.login().map_or_else(
            || "Not signed in".to_owned(),
            |login| format!("Signed in as {login}"),
        );
        div()
            .w(px(LIST))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.tree))
            .border_r_1()
            .border_color(rgb(palette.border))
            .body()
            .child(
                div()
                    .flex_none()
                    .px(px(S3))
                    .pt(px(S3))
                    .pb(px(S2))
                    .caption()
                    .semibold()
                    .text_color(rgb(palette.muted))
                    .truncate()
                    .child(format!("ADMIN · {}", self.place.target.database)),
            )
            .child(div().flex().flex_col().gap(px(1.)).children(rows))
            .child(div().flex_1())
            .child(
                div()
                    .flex_none()
                    .px(px(S3))
                    .py(px(S3))
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .border_t_1()
                    .border_color(rgb(palette.border))
                    .child(
                        div()
                            .semibold()
                            .text_color(rgb(palette.tree_text))
                            .truncate()
                            .child(who),
                    )
                    .child(div().caption().text_color(rgb(palette.muted)).child(
                        "Admin reads the catalog and statistics views only, never table rows.",
                    )),
            )
    }

    /// What a page's row says needs doing there, from what was last read:
    /// nothing when nothing does, or nothing has been read yet.
    fn mark(&self, page: Page, palette: &Palette) -> Option<(String, u32)> {
        match page {
            Page::Sessions => match &self.read {
                Read::Ready { activity, .. } => {
                    let chains = activity.chains().len();
                    (chains > 0).then(|| (format!("{chains} blocking"), palette.danger))
                }
                Read::Nothing | Read::Failed(_) => None,
            },
            Page::Maintenance => {
                if self.running.is_some() {
                    return Some(("running".to_owned(), palette.accent));
                }
                let jobs = self.upkeep.ready()?.jobs.len();
                (jobs > 0).then(|| (format!("{jobs} to do"), palette.warning))
            }
            Page::Settings => {
                let worth = self
                    .settings
                    .ready()?
                    .iter()
                    .filter(|setting| setting.why.is_some())
                    .count();
                (worth > 0).then(|| (format!("{worth} to review"), palette.accent))
            }
            Page::Access => self
                .access
                .as_ref()
                .is_some_and(sequelizer_engine::admin::Access::limited)
                .then(|| ("limited".to_owned(), palette.warning)),
            Page::Overview | Page::Health | Page::Roles => None,
        }
    }

    /// Where the person is in Admin, for the assistant: the page and what
    /// was counted on it. Counts and names only, never a query's text or
    /// a value from a row, whatever the connection's AI privacy.
    pub(in crate::shell) fn where_text(&self) -> String {
        let title = PAGES
            .iter()
            .find(|(page, _)| *page == self.page)
            .map_or("Admin", |(_, name)| *name);
        let counted = match self.page {
            Page::Sessions | Page::Overview => match &self.read {
                Read::Ready { activity, .. } => Some(format!(
                    "{} of {} connections in use, {} busy or in a transaction, {} chains of waits{}",
                    activity.total,
                    activity.max,
                    activity.sessions.len(),
                    activity.chains().len(),
                    if activity.sees_all {
                        ""
                    } else {
                        "; this login can't see other logins' queries or waits"
                    }
                )),
                Read::Nothing | Read::Failed(_) => None,
            },
            Page::Maintenance => self.upkeep.ready().map(|upkeep| {
                let running = self.running.as_ref().map_or(String::new(), |running| {
                    format!("; running: {}", running.job.title)
                });
                format!("{} jobs suggested{running}", upkeep.jobs.len())
            }),
            Page::Settings => self.settings.ready().map(|settings| {
                let worth = settings.iter().filter(|s| s.why.is_some()).count();
                format!("{worth} settings worth a look, of {}", settings.len())
            }),
            Page::Access => self.access.as_ref().map(|access| {
                let closed: Vec<&str> = access
                    .areas
                    .iter()
                    .filter(|area| area.needs.is_some())
                    .map(|area| area.key.name())
                    .collect();
                if closed.is_empty() {
                    format!("{} may do everything here", access.login)
                } else {
                    format!("{} is limited in: {}", access.login, closed.join(", "))
                }
            }),
            Page::Health | Page::Roles => None,
        };
        let login = self
            .login()
            .map_or(String::new(), |login| format!(" (signed in as {login})"));
        match counted {
            Some(counted) => format!("Admin › {title}{login}: {counted}"),
            None => format!("Admin › {title}{login}"),
        }
    }
}
