//! The window's frame, drawn from the shell's state on each frame: the
//! title bar, the section rail, the list, the tab strip and toolbar over
//! the editor and results, and the status bar. Sizes come from
//! `theme::size`, type from `theme::ty`, pieces from `ui`.

use gpui::{
    ClickEvent, Context, Div, InteractiveElement, IntoElement, MouseButton, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement, Styled, WindowControlArea, div, prelude::*,
    px, relative, rgb, rgba,
};
use sequelizer_store::SavedConnection;

use super::{LastRun, Link, NewTab, Panel, QueryTab, Shell, ToggleList};
use crate::assets::Icon;
use crate::grid::ResultGrid;
use crate::theme::size::{
    ICON, ICON_RAIL, ICON_SMALL, LIST, PANEL_HEAD, RADIUS, RADIUS_SMALL, RAIL, S1, S2, S3, S4,
    STATUS, TABS, TITLE_BAR, TOOLBAR,
};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{
    Button, Kind, badge, button_shadow, caption, dot, icon, icon_button, keys_chip, tip,
};
use crate::units;

/// A tab is no wider than this; its title is cut to fit.
const TAB_MAX: f32 = 200.;
/// The divider's grip: wider than the line drawn, so it is easy to catch.
const GRIP: f32 = 7.;
/// Where the blank query's words sit over the editor: under its first line,
/// in line with the code.
const BLANK_TOP: f32 = 40.;
const BLANK_LEFT: f32 = 44.;

impl Shell {
    /// The connection the window works on, across the top, with its
    /// environment: a coloured strip along the bar's foot and the name.
    /// The window drags by the bar; a double click zooms, as on any Mac
    /// window.
    pub(super) fn title_bar(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let environment = self.environment();
        let marked = environment.map(|e| palette.environment(e));
        let (name, database) = match &self.link {
            Link::None => (None, None),
            Link::Connecting { label, .. } | Link::Failed { label, .. } => {
                (Some(label.to_string()), None)
            }
            Link::Open {
                label, connection, ..
            } => {
                // An unsaved connection's label already ends in its
                // database: say it once.
                let database = connection.database();
                let named = !label.ends_with(&format!("/{database}"));
                (Some(label.to_string()), named.then(|| database.to_owned()))
            }
        };
        let switcher = div()
            .id("switch-connection")
            .h(px(26.))
            .flex()
            .items_center()
            .gap(px(6.))
            .pl(px(S2))
            .pr(px(6.))
            .rounded(px(RADIUS))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(palette.hover_side)))
            .tooltip(tip("Connections", Some("⌘B"), self.appearance))
            .child(icon(Icon::Database, ICON, marked.unwrap_or(palette.accent)))
            .child(match name {
                Some(name) => div().body().semibold().child(name),
                None => div()
                    .body()
                    .text_color(rgb(palette.muted))
                    .child("No connection"),
            })
            .child(icon(Icon::ChevronDown, ICON_SMALL, palette.muted))
            .on_click(cx.listener(|_, _, window, cx| {
                window.dispatch_action(Box::new(ToggleList), cx);
            }));
        div()
            .id("title-bar")
            .window_control_area(WindowControlArea::Drag)
            .on_click(cx.listener(|_, event: &ClickEvent, window, _| {
                if event.click_count() == 2 {
                    window.titlebar_double_click();
                }
            }))
            .relative()
            .h(px(TITLE_BAR))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(S1))
            // The traffic lights, which the system draws, and room after.
            .pl(px(80.))
            .pr(px(S3))
            .bg(rgb(palette.title_bar))
            .border_b_1()
            .border_color(rgb(palette.border))
            .text_color(rgb(palette.title_text))
            .child(switcher)
            .children(database.map(|database| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(S1))
                    .body()
                    .text_color(rgb(palette.muted))
                    .child(div().text_color(rgb(palette.strong)).child("/"))
                    .child(database)
            }))
            .children(environment.map(|e| {
                div()
                    .ml(px(S2))
                    .child(badge(e.display_name(), palette.environment(e)))
            }))
            // The environment's strip, over the bar's own edge.
            .children(marked.map(|color| {
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(px(-1.))
                    .h(px(2.))
                    .bg(rgb(color))
            }))
    }

    /// What you do, never objects. One section so far, SQL; the switches
    /// for the appearance and the list sit at the foot.
    pub(super) fn rail(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let (look, look_label, look_tip) = match self.appearance {
            Appearance::Light => (Icon::Moon, "Dark", "Switch to Slate dark"),
            Appearance::Dark => (Icon::Sun, "Light", "Switch to Slate light"),
        };
        let list_tip = if self.list_open {
            "Hide the list"
        } else {
            "Show the list"
        };
        div()
            .w(px(RAIL))
            .flex_none()
            .h_full()
            .py(px(S2))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(S1))
            .bg(rgb(palette.rail))
            .border_r_1()
            .border_color(rgb(palette.border))
            .child(section("rail-sql", Icon::Code, "SQL", true, palette))
            .child(div().flex_1())
            .child(
                section("rail-look", look, look_label, false, palette)
                    .tooltip(tip(look_tip, None, self.appearance))
                    .on_click(cx.listener(|shell, _, _, cx| shell.toggle_appearance(cx))),
            )
            .child(
                section("rail-list", Icon::Sidebar, "⌘B", false, palette)
                    .tooltip(tip(list_tip, Some("⌘B"), self.appearance))
                    .on_click(cx.listener(|_, _, window, cx| {
                        window.dispatch_action(Box::new(ToggleList), cx);
                    })),
            )
    }

    /// The SQL section's list. Until the explorer lands it holds the saved
    /// connections, each marked with its environment's colour.
    pub(super) fn list(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let here = self.link.saved();
        let rows = self.saved.iter().map(|saved| {
            let state = if here == Some(saved.id) {
                match self.link {
                    Link::Connecting { .. } => Row::Connecting,
                    Link::Failed { .. } => Row::Failed,
                    _ => Row::Open,
                }
            } else {
                Row::Closed
            };
            Self::connection_row(saved, state, palette, self.appearance, cx)
        });
        div()
            .w(px(LIST))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.tree))
            .border_r_1()
            .border_color(rgb(palette.border))
            .text_color(rgb(palette.tree_text))
            .child(
                div()
                    .h(px(TABS))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pl(px(S4))
                    .pr(px(6.))
                    .child(caption("Connections", palette))
                    .child(
                        icon_button("new-connection", Icon::Plus, palette.muted, palette)
                            .tooltip(tip("New connection", None, self.appearance))
                            .on_click(cx.listener(|shell, _, window, cx| {
                                shell.open_form(None, window, cx);
                            })),
                    ),
            )
            .when(self.saved.is_empty(), |list| {
                list.child(Self::empty_list(palette, cx))
            })
            .child(
                div()
                    .id("connection-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(S2))
                    .pb(px(S2))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(rows),
            )
    }

    /// The list before anything is saved: what it is for, and the way in.
    fn empty_list(palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        div()
            .px(px(S4))
            .pt(px(S2))
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(
                div()
                    .body()
                    .semibold()
                    .text_color(rgb(palette.tree_text))
                    .child("No saved connections"),
            )
            .child(
                div()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child("Save one to connect in a click. Its password goes to the Keychain."),
            )
            .child(
                div().pt(px(S1)).child(
                    Button::new("first-connection", "New connection")
                        .icon(Icon::Plus)
                        .small()
                        .render(palette)
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.open_form(None, window, cx);
                        })),
                ),
            )
    }

    /// One saved connection: its environment's dot, its name, and where it
    /// points. Click to connect; the pencil edits it.
    fn connection_row(
        saved: &SavedConnection,
        state: Row,
        palette: &Palette,
        appearance: Appearance,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let id = saved.id;
        let row_id = u64::try_from(id).unwrap_or_default();
        let group = SharedString::from(format!("connection-{row_id}"));
        let current = state != Row::Closed;
        let (detail, detail_ink) = match state {
            Row::Connecting => ("Connecting…".to_owned(), palette.muted),
            Row::Failed => (
                "Couldn’t connect · see the status bar".to_owned(),
                palette.danger,
            ),
            Row::Open | Row::Closed => (
                format!("{}@{} / {}", saved.user, saved.host, saved.database),
                palette.muted,
            ),
        };
        let hover = palette.hover_side;
        div()
            .id(("connection", row_id))
            .group(group.clone())
            .flex()
            .items_center()
            .gap(px(10.))
            .pl(px(S2))
            .pr(px(S1))
            .py(px(6.))
            .rounded(px(RADIUS))
            .cursor_pointer()
            .when(current, |d| d.bg(rgb(palette.chip)))
            .when(!current, |d| d.hover(move |s| s.bg(rgb(hover))))
            .on_click(cx.listener(move |shell, _, _, cx| shell.open_saved(id, cx)))
            .child(dot(palette.environment(saved.environment), 8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .body()
                            .truncate()
                            .when(current, |d| d.semibold().text_color(rgb(palette.chip_text)))
                            .child(SharedString::from(saved.name.to_string())),
                    )
                    .child(
                        div()
                            .caption()
                            .truncate()
                            .text_color(rgb(detail_ink))
                            .child(detail),
                    ),
            )
            .child(
                icon_button(("edit", row_id), Icon::Pencil, palette.muted, palette)
                    .when(!current, |d| {
                        d.invisible().group_hover(group, Styled::visible)
                    })
                    .tooltip(tip("Edit connection", None, appearance))
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        cx.stop_propagation();
                        shell.open_form(Some(id), window, cx);
                    })),
            )
    }

    /// Tabs, the toolbar, and the active tab's editor over its results.
    pub(super) fn work_area(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let Some(tab) = self.active_tab() else {
            return div().flex_1();
        };
        let accent = palette.focus;
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(self.tab_strip(palette, cx))
            .child(self.toolbar(palette, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .relative()
                            .flex_basis(relative(tab.split))
                            .flex_grow()
                            .min_h_0()
                            .bg(rgb(palette.work))
                            .child(tab.editor.clone())
                            .when(tab.editor.read(cx).is_blank(), |d| {
                                d.child(self.blank_query(palette))
                            }),
                    )
                    // The divider: a line, with a wider grip over it.
                    .child(
                        div()
                            .relative()
                            .h(px(1.))
                            .flex_none()
                            .bg(rgb(palette.border))
                            .child(
                                div()
                                    .id("divider")
                                    .absolute()
                                    .left_0()
                                    .right_0()
                                    .top(px(-(GRIP - 1.) / 2.))
                                    .h(px(GRIP))
                                    .cursor_row_resize()
                                    .when(self.dragging, |d| d.bg(rgba(accent)))
                                    .hover(move |s| s.bg(rgba(accent)))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|shell, _, _, cx| {
                                            shell.dragging = true;
                                            cx.stop_propagation();
                                            cx.notify();
                                        }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_basis(relative(1.0 - tab.split))
                            .flex_grow()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .child(self.panel_head(tab, palette, cx))
                            .child(div().flex_1().min_h_0().map(|d| match tab.panel {
                                Panel::Result => d.child(tab.results.clone()),
                                Panel::History => d.child(self.history.clone()),
                            })),
                    ),
            )
    }

    /// One tab per query. The active one joins the surface below it and
    /// carries the environment's colour along its top.
    fn tab_strip(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let edge = self
            .environment()
            .map_or(palette.accent, |e| palette.environment(e));
        let appearance = self.appearance;
        let tabs = self.tabs.iter().enumerate().map(|(index, tab)| {
            let here = index == self.active;
            let running = tab.running.is_some();
            let failed = tab.last.is_some_and(|last| last.failed) && !running;
            let group = SharedString::from(format!("tab-{}", tab.number));
            let hover = palette.hover_side;
            div()
                .id(("tab", tab.number))
                .group(group.clone())
                .relative()
                .h_full()
                .max_w(px(TAB_MAX))
                .flex()
                .items_center()
                .gap(px(6.))
                .pl(px(S3))
                .pr(px(6.))
                .body()
                .cursor_pointer()
                .when(here, |d| {
                    d.bg(rgb(palette.work))
                        .semibold()
                        .text_color(rgb(palette.work_text))
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .h(px(2.))
                                .bg(rgb(edge)),
                        )
                })
                .when(!here, |d| {
                    d.text_color(rgb(palette.muted))
                        .hover(move |s| s.bg(rgb(hover)))
                })
                .on_click(cx.listener(move |shell, _, window, cx| {
                    shell.show_tab(index, window, cx);
                }))
                .child(icon(
                    Icon::Code,
                    ICON_SMALL,
                    if running {
                        palette.accent
                    } else if failed {
                        palette.danger
                    } else {
                        palette.muted
                    },
                ))
                .child(div().truncate().child(format!("Query {}", tab.number)))
                .child(
                    div()
                        .id(("close-tab", tab.number))
                        .size(px(18.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(RADIUS_SMALL))
                        // Close shows on hover, so a row of tabs reads as names.
                        .invisible()
                        .group_hover(group, Styled::visible)
                        .hover(|s| s.bg(rgb(palette.line)))
                        .tooltip(tip("Close tab", Some("⌘W"), appearance))
                        .child(icon(Icon::Close, ICON_SMALL, palette.muted))
                        .on_click(cx.listener(move |shell, _, window, cx| {
                            cx.stop_propagation();
                            shell.close_tab(index, window, cx);
                        })),
                )
        });
        div()
            .h(px(TABS))
            .flex_none()
            .flex()
            .items_center()
            .bg(rgb(palette.tabs))
            .border_b_1()
            .border_color(rgb(palette.border))
            .children(tabs)
            .child(
                div().px(px(6.)).child(
                    icon_button("new-tab", Icon::Plus, palette.muted, palette)
                        .tooltip(tip("New query tab", Some("⌘T"), appearance))
                        .on_click(cx.listener(|_, _, window, cx| {
                            window.dispatch_action(Box::new(NewTab), cx);
                        })),
                ),
            )
    }

    /// Run, or Cancel while running; then what Run will do, or why it
    /// can't.
    fn toolbar(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let running = self.active_tab().is_some_and(|tab| tab.running.is_some());
        let connected = self.link.connection().is_some();
        let action = if running {
            // Cancelling is safe, so it is not red: red is for what destroys.
            Button::new("run", "Cancel")
                .kind(Kind::Secondary)
                .icon(Icon::Stop)
                .keys("⌘.")
        } else {
            Button::new("run", "Run")
                .kind(Kind::Primary)
                .icon(Icon::Play)
                .keys("⌘↵")
                .disabled(!connected)
        };
        // While open: which connection and login the statement runs as,
        // kept to the right, as the boards set it.
        let context = match &self.link {
            Link::Open {
                label, connection, ..
            } => Some(format!("{label} · {}", connection.user())),
            _ => None,
        };
        let note: Div = match &self.link {
            Link::Open { .. } => div(),
            Link::Connecting { .. } => div().text_color(rgb(palette.muted)).child("Connecting…"),
            Link::None | Link::Failed { .. } => div()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_color(rgb(palette.muted))
                .child(icon(Icon::Alert, ICON, palette.staging))
                .child("Not connected. Completion uses a sample catalog until you open one."),
        };
        div()
            .h(px(TOOLBAR))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(S3))
            .px(px(S3))
            .bg(rgb(palette.work))
            .border_b_1()
            .border_color(rgb(palette.line))
            .child(
                action
                    .render(palette)
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        if running {
                            window.dispatch_action(Box::new(crate::Cancel), cx);
                        } else if let Some(tab) = shell.active_tab() {
                            tab.editor.update(cx, |editor, cx| editor.run_statement(cx));
                        }
                    })),
            )
            .child(note.small().truncate())
            .child(div().flex_1())
            .children(context.map(|context| {
                div()
                    .small()
                    .truncate()
                    .text_color(rgb(palette.muted))
                    .child(context)
            }))
    }

    /// Over an empty editor: what the tab is for and how to begin. It
    /// takes no clicks; typing replaces it.
    fn blank_query(&self, palette: &Palette) -> impl IntoElement {
        let title = match &self.link {
            Link::Open { label, .. } => format!("A blank query on {label}"),
            _ => "A blank query".to_owned(),
        };
        let way = |which: Icon, text: &'static str| {
            div()
                .flex()
                .items_center()
                .gap(px(S3))
                .child(icon(which, ICON, palette.muted))
                .child(text)
        };
        div()
            .absolute()
            .top(px(BLANK_TOP))
            .left(px(BLANK_LEFT))
            .right(px(S4))
            .flex()
            .flex_col()
            .gap(px(S2))
            .text_color(rgb(palette.work_text))
            .child(div().title().child(title))
            .child(div().text_color(rgb(palette.muted)).child(
                "Start typing; table and column names complete from the catalog. Or begin from:",
            ))
            .child(way(
                Icon::Database,
                "SELECT * FROM a table: type its name, then ⇥",
            ))
            .child(way(
                Icon::Play,
                "⌘↵ runs the statement under the cursor; ⌘. cancels it",
            ))
            .child(way(
                Icon::Code,
                "⌃Space lists what fits where the cursor is",
            ))
    }

    /// The results panel's header: Result and History on the left, what
    /// the result or the history holds on the right.
    fn panel_head(
        &self,
        tab: &QueryTab,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let connected = match &self.link {
            Link::Open { label, .. } => Some(&**label),
            _ => None,
        };
        let (summary, failed, countable, counting) = match tab.panel {
            Panel::Result => tab
                .results
                .read(cx)
                .summary()
                .map_or((None, false, false, false), |s| {
                    (Some(s.text), s.failed, s.countable, s.counting)
                }),
            Panel::History => (
                connected.and_then(|label| self.history.read(cx).summary(label)),
                false,
                false,
                false,
            ),
        };
        let results = tab.results.downgrade();
        div()
            .h(px(PANEL_HEAD))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(S3))
            .pl(px(S2))
            .pr(px(S3))
            .bg(rgb(palette.work))
            .border_b_1()
            .border_color(rgb(palette.line))
            .child(
                div()
                    .h_full()
                    .flex()
                    .child(panel_tab(Panel::Result, "Result", tab.panel, palette, cx))
                    .when(connected.is_some(), |d| {
                        d.child(panel_tab(
                            Panel::History,
                            if tab.panel == Panel::History {
                                "History · this connection"
                            } else {
                                "History"
                            },
                            tab.panel,
                            palette,
                            cx,
                        ))
                    }),
            )
            .child(div().flex_1())
            .children(summary.map(|text| {
                div()
                    .small()
                    .tabular()
                    .truncate()
                    .text_color(rgb(if failed {
                        palette.danger
                    } else {
                        palette.muted
                    }))
                    .child(text)
            }))
            .when(countable, |d| {
                d.child(
                    Button::new("count-rows", "Count rows")
                        .kind(Kind::Quiet)
                        .small()
                        .render(palette)
                        .on_click(move |_, _, cx| {
                            // The tab closed meanwhile: nothing to count.
                            results.update(cx, ResultGrid::count).ok();
                        }),
                )
            })
            .when(counting, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .small()
                        .text_color(rgb(palette.muted))
                        .child(keys_chip("⌘.", palette, false))
                        .child("stops counting"),
                )
            })
    }

    /// Connection health, then the active tab's last run and the cursor.
    /// Always there, and only ever what is true now.
    pub(super) fn status_bar(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let (light, state) = match &self.link {
            Link::None => (palette.strong, "Not connected".to_owned()),
            Link::Connecting { .. } => (palette.staging, "Connecting…".to_owned()),
            Link::Open { connection, .. } => (
                palette.ok,
                format!(
                    "{} {}",
                    connection.capabilities().dialect.display_name(),
                    connection.version()
                ),
            ),
            Link::Failed { message, .. } => {
                (palette.danger, format!("Couldn’t connect: {message}"))
            }
        };
        let environment = self.environment().map(|environment| {
            div()
                .flex()
                .items_center()
                .gap(px(S3))
                .child(separator(palette))
                .child(
                    div()
                        .semibold()
                        .text_color(rgb(palette.environment(environment)))
                        .child(environment.display_name()),
                )
        });
        let tab = self.active_tab();
        let last = tab.and_then(|tab| match (&tab.running, tab.last) {
            (Some(_), _) => Some(("Running…".to_owned(), palette.accent)),
            (None, Some(last)) if last.failed => Some((
                format!("Failed after {}", units::duration(last.took)),
                palette.danger,
            )),
            (None, Some(last)) => Some((last_words(last), palette.status_text)),
            (None, None) => None,
        });
        let cursor = tab.map(|tab| {
            let (line, column) = tab.editor.read(cx).cursor();
            format!("Ln {line}, Col {column}")
        });
        div()
            .h(px(STATUS))
            .flex_none()
            .px(px(S3))
            .flex()
            .items_center()
            .gap(px(S3))
            .bg(rgb(palette.status))
            .border_t_1()
            .border_color(rgb(palette.border))
            .caption()
            .tabular()
            .text_color(rgb(palette.status_text))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .min_w_0()
                    .child(dot(light, 7.))
                    .child(div().truncate().child(state)),
            )
            .children(environment)
            .child(div().flex_1())
            .children(last.map(|(text, ink)| div().text_color(rgb(ink)).child(text)))
            .children(cursor.map(|cursor| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .child(separator(palette))
                    .child(cursor)
            }))
    }
}

/// A connection row's relation to the window's connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    Closed,
    Connecting,
    Open,
    Failed,
}

/// A thin upright rule between status bar facts.
fn separator(palette: &Palette) -> Div {
    div().w(px(1.)).h(px(12.)).bg(rgb(palette.strong))
}

/// A section on the rail: its icon over its name.
fn section(
    id: &'static str,
    which: Icon,
    label: &'static str,
    active: bool,
    palette: &Palette,
) -> Stateful<Div> {
    let ink = if active {
        palette.chip_text
    } else {
        palette.muted
    };
    let hover = palette.hover_side;
    div()
        .id(id)
        .w(px(RAIL - 2. * S2))
        .py(px(6.))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(3.))
        .rounded(px(RADIUS))
        .cursor_pointer()
        .micro()
        .medium()
        .text_color(rgb(ink))
        // The active section is a raised card on the rail, as the boards draw it.
        .when(active, |d| {
            d.bg(rgb(palette.work)).shadow(button_shadow(palette))
        })
        .when(!active, |d| d.hover(move |s| s.bg(rgb(hover))))
        .child(icon(which, ICON_RAIL, ink))
        .child(label)
}

/// One of the results panel's tabs: the shown one semibold over an
/// accent line, the other quiet.
fn panel_tab(
    panel: Panel,
    label: &'static str,
    shown: Panel,
    palette: &Palette,
    cx: &Context<Shell>,
) -> impl IntoElement {
    let here = panel == shown;
    let strong = palette.work_text;
    div()
        .id(label)
        .relative()
        .h_full()
        .px(px(S3))
        .flex()
        .items_center()
        .cursor_pointer()
        .when(here, |d| {
            d.semibold().text_color(rgb(strong)).child(
                div()
                    .absolute()
                    .bottom_0()
                    .left(px(S2))
                    .right(px(S2))
                    .h(px(2.))
                    .rounded(px(1.))
                    .bg(rgb(palette.accent)),
            )
        })
        .when(!here, |d| {
            d.text_color(rgb(palette.muted))
                .hover(move |s| s.text_color(rgb(strong)))
        })
        .child(label)
        .on_click(cx.listener(move |shell, _, _, cx| shell.show_panel(panel, cx)))
}

/// The status bar's words for a finished statement.
fn last_words(last: LastRun) -> String {
    let took = units::duration(last.took);
    match (last.rows, last.paged) {
        (Some(rows), _) => format!("{} in {took}", units::count(rows, "row", "rows")),
        (None, true) => format!("First page in {took}"),
        (None, false) => format!("Done in {took}"),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{LastRun, last_words};

    #[test]
    fn a_paged_result_says_its_time_is_the_first_pages() {
        let last = |rows, paged| LastRun {
            took: Duration::from_millis(9),
            rows,
            paged,
            failed: false,
        };
        assert_eq!(last_words(last(None, true)), "First page in 9 ms");
        assert_eq!(last_words(last(Some(3), true)), "3 rows in 9 ms");
        assert_eq!(last_words(last(Some(1), false)), "1 row in 9 ms");
        assert_eq!(last_words(last(None, false)), "Done in 9 ms");
    }
}
