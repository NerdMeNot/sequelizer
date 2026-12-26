//! What a login without `pg_monitor`, or `MySQL`'s PROCESS, can and can't see here, and what an
//! admin would run to let it.

use gpui::{ClipboardItem, Context, Div, ParentElement, Styled, div, prelude::*, px, rgb, rgba};

use super::Monitor;
use crate::assets::Icon;
use crate::theme::Palette;
use crate::theme::size::{ICON, RADIUS, RADIUS_LARGE, S2, S3, S4, S6};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, icon, icon_button, popover_shadow, tip};

const SHEET: f32 = 560.;
const ROW: f32 = 36.;
const NAME: f32 = 182.;

/// Each thing here, what it is, and whether any login sees it.
const SEEN: [(&str, &str, bool); 5] = [
    ("How busy it is", "Connections, and reads from memory", true),
    (
        "Whether anyone waits",
        "How many sessions wait for a lock",
        true,
    ),
    ("Its own queries", "Text and time", true),
    (
        "Other people\u{2019}s queries",
        "What runs, and for how long",
        false,
    ),
    ("Replica delay", "Shown only to monitoring logins", false),
];

impl Monitor {
    pub(super) fn explained(&self, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let login = self.now().filter(|_| self.explaining)?.login.as_ref();
        let grant = crate::db::monitor_grant(self.dialect(), login);
        let rows = SEEN.iter().map(|(name, what, seen)| {
            let (which, ink) = if *seen {
                (Icon::Check, palette.ok)
            } else {
                (Icon::Lock, palette.muted)
            };
            div()
                .h(px(ROW))
                .flex()
                .items_center()
                .gap(px(S3))
                .border_t_1()
                .border_color(rgb(palette.line))
                .child(icon(which, ICON, ink))
                .child(div().w(px(NAME)).flex_none().medium().child(*name))
                .child(div().text_color(rgb(palette.muted)).child(*what))
        });
        let sheet = div()
            .debug_selector(|| "monitor-limited".to_owned())
            .w(px(SHEET))
            .max_w_full()
            .p(px(PAGE_IN))
            .flex()
            .flex_col()
            .gap(px(S4))
            .rounded(px(RADIUS_LARGE))
            .bg(rgb(palette.work))
            .border_1()
            .border_color(rgb(palette.border))
            .shadow(popover_shadow(palette))
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .heading()
                            .child(format!("What {login} can see")),
                    )
                    .child(
                        icon_button("monitor-limited-close", Icon::Close, palette.muted, palette)
                            .tooltip(tip("Close", Some("esc")))
                            .on_click(cx.listener(|view, _, _, cx| view.show(view.page, cx))),
                    ),
            )
            .child(div().children(rows))
            .child("An admin can allow the rest. It gives no access to your tables\u{2019} rows.")
            .child(to_run(&grant, palette))
            .child(
                div().flex().justify_end().child(
                    Button::new("monitor-go-on", "Go on without")
                        .kind(Kind::Primary)
                        .render(palette)
                        .debug_selector(|| "monitor-go-on".to_owned())
                        .on_click(cx.listener(|view, _, _, cx| view.show(view.page, cx))),
                ),
            );
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .p(px(S6))
                .bg(rgba(palette.shadow))
                .occlude()
                .child(sheet),
        )
    }
}

const PAGE_IN: f32 = 20.;

/// What an admin would run, to copy.
fn to_run(grant: &str, palette: &Palette) -> Div {
    let copied = grant.to_owned(); // the button's own
    div()
        .py(px(S2))
        .pl(px(S3))
        .pr(px(S2))
        .flex()
        .items_center()
        .gap(px(S2))
        .rounded(px(RADIUS))
        .bg(rgb(palette.stripe))
        .child(
            div().flex_1().min_w_0().mono().children(
                grant
                    .lines()
                    .map(|line| div().truncate().child(line.to_owned())),
            ),
        )
        .child(
            Button::new("monitor-grant", "Copy")
                .icon(Icon::Copy)
                .render(palette)
                .on_click(move |_, _, cx| {
                    // May be pressed again.
                    cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                }),
        )
}
