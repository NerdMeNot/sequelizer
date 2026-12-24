//! The window's frame, drawn from the shell's state on each frame: the
//! title bar, the section rail, the list, the tab strip and toolbar over
//! the editor and results, and the status bar. Sizes come from
//! `theme::size`, type from `theme::ty`, pieces from `ui`.

use gpui::{
    ClickEvent, Context, Div, ElementId, InteractiveElement, IntoElement, MouseButton,
    ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, WindowControlArea,
    div, prelude::*, px, relative, rgb, rgba,
};

use super::{
    Dock, EditWithAi, LastRun, Link, NewTab, Panel, QueryTab, SaveSql, Shell, ShowAdmin, ShowAtlas,
    ShowConverse, Side, ToggleAssistant, ToggleList,
};
use crate::assets::Icon;
use crate::grid::ResultGrid;
use crate::theme::size::{
    ICON, ICON_RAIL, ICON_SMALL, LIST, PANEL_HEAD, RADIUS, RADIUS_SMALL, RAIL, S1, S2, S3, S4,
    STATUS, TABS, TITLE_BAR, TOOLBAR,
};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind, badge, button_shadow, dot, icon, icon_button, keys_chip, tip};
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
        let marked = environment.map(|e| palette.hue(e.hue));
        let (name, database) = match &self.link {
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
            .when(!self.places.open, |d| {
                d.tooltip(tip(
                    "Open another database in its window, or close this one",
                    None,
                    self.appearance,
                ))
            })
            .child(icon(Icon::Database, ICON, marked.unwrap_or(palette.accent)))
            .child(match name {
                Some(name) => div().body().semibold().child(name),
                None => div()
                    .body()
                    .text_color(rgb(palette.muted))
                    .child("No connection"),
            })
            .child(icon(Icon::ChevronDown, ICON_SMALL, palette.muted))
            .on_click(cx.listener(|shell, _, _, cx| shell.toggle_places(cx)));
        let switcher = div()
            .relative()
            .child(switcher)
            .when(self.places.open, |d| d.child(self.places_menu(palette, cx)));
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
                div().ml(px(S2)).child(if self.switcher.siblings.len() > 1 {
                    self.switcher(e, palette, cx)
                } else {
                    badge(e.name.to_string(), palette.hue(e.hue)).into_any_element()
                })
            }))
            .child(div().flex_1())
            // ⌘P, once there is something to go to.
            .when(self.link.connection().is_some(), |bar| {
                bar.child(Self::go_to_button(palette, cx))
            })
            // The assistant opens on the right, so its switch is here.
            .children(self.ai_on(cx).then(|| self.assist_button(palette, cx)))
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

    /// The title bar's switch for the assistant's dock, lit while it is
    /// open.
    fn assist_button(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let open = self.dock == Dock::Assistant;
        div()
            .id("assist-toggle")
            .debug_selector(|| "assist-toggle".to_owned())
            .ml(px(S1))
            .h(px(24.))
            .px(px(S2))
            .flex()
            .items_center()
            .gap(px(S1))
            .rounded(px(RADIUS))
            .border_1()
            .cursor_pointer()
            .body()
            .when(open, |d| {
                d.bg(rgb(palette.dock))
                    .border_color(rgb(palette.accent))
                    .text_color(rgb(palette.accent))
            })
            .when(!open, |d| {
                d.border_color(rgb(palette.border))
                    .text_color(rgb(palette.muted))
                    .hover(|s| s.bg(rgb(palette.hover_side)))
            })
            .tooltip(tip(
                if open {
                    "Hide the assistant"
                } else {
                    "The assistant"
                },
                Some("⌘I"),
                self.appearance,
            ))
            .child(icon(
                Icon::Sparkle,
                ICON_SMALL,
                if open { palette.accent } else { palette.muted },
            ))
            .child("Assist")
            .on_click(cx.listener(|_, _, window, cx| {
                window.dispatch_action(Box::new(ToggleAssistant), cx);
            }))
    }

    /// The title bar's way into ⌘O: objects here, and other connections.
    fn go_to_button(palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        div()
            .id("go-to-object")
            .debug_selector(|| "go-to-object".to_owned())
            .h(px(24.))
            .px(px(S2))
            .flex()
            .items_center()
            .gap(px(S2))
            .rounded(px(RADIUS))
            .border_1()
            .border_color(rgb(palette.border))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(palette.hover_side)))
            .body()
            .text_color(rgb(palette.muted))
            .child("Go to anything")
            .child(keys_chip("⌘O", palette, false))
            .on_click(cx.listener(|shell, _, window, cx| {
                shell.go_to_object("", window, cx);
            }))
    }

    /// What you do, never objects: SQL, Saved, and Admin where the engine
    /// has one. The switches for the appearance and the list sit at the
    /// foot. The assistant isn't a section: it opens from the title bar.
    /// The rail's Converse: conversations about the database.
    fn rail_converse(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        section(
            "rail-converse",
            Icon::Chat,
            "Converse",
            self.converse_shown(),
            palette,
        )
        .debug_selector(|| "rail-converse".to_owned())
        .tooltip(tip(
            "Converse: ask about this database",
            None,
            self.appearance,
        ))
        .on_click(cx.listener(|_, _, window, cx| {
            window.dispatch_action(Box::new(ShowConverse), cx);
        }))
    }

    /// The rail's Atlas: what is understood about the database.
    fn rail_atlas(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        section(
            "rail-atlas",
            Icon::Database,
            "Atlas",
            self.atlas_shown(),
            palette,
        )
        .tooltip(tip(
            "Atlas: what is understood about this database, for every environment",
            Some("⇧⌘U"),
            self.appearance,
        ))
        .on_click(cx.listener(|_, _, window, cx| {
            window.dispatch_action(Box::new(ShowAtlas), cx);
        }))
    }

    /// Admin, with a dot while something on the server needs a person.
    fn rail_admin(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement + use<> {
        let trouble = self.trouble();
        section(
            "rail-admin",
            Icon::Wrench,
            "Admin",
            self.admin_shown(),
            palette,
        )
        .relative()
        // Over the icon's corner: nothing moves as it comes.
        .children(trouble.is_some().then(|| {
            div()
                .debug_selector(|| "rail-trouble".to_owned())
                .absolute()
                .top(px(S1))
                .right(px(S2))
                .child(dot(palette.amber, 8.))
        }))
        .tooltip(tip(
            trouble.unwrap_or_else(|| "Admin: sessions, locks and the server itself".to_owned()),
            Some("⇧⌘A"),
            self.appearance,
        ))
        .on_click(cx.listener(|_, _, window, cx| {
            window.dispatch_action(Box::new(ShowAdmin), cx);
        }))
    }

    pub(super) fn rail(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let (look, look_label, look_tip) = match self.appearance {
            Appearance::Light => (Icon::Moon, "Dark", "Switch to Slate dark"),
            Appearance::Dark => (Icon::Sun, "Light", "Switch to Slate light"),
        };
        let work = !self.off_work();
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
            .child(
                section(
                    "rail-sql",
                    Icon::Code,
                    "SQL",
                    work && self.side == Side::Explorer,
                    palette,
                )
                .on_click(cx.listener(|shell, _, window, cx| {
                    shell.show_side(Side::Explorer, window, cx);
                })),
            )
            .children(self.ai_on(cx).then(|| self.rail_converse(palette, cx)))
            .child(self.rail_atlas(palette, cx))
            .children(
                [
                    (Side::Saved, "rail-saved", Icon::Bookmark, "Saved"),
                    (Side::History, "rail-history", Icon::History, "History"),
                ]
                .map(|(side, id, which, label)| {
                    let (said, keys) = match side {
                        Side::Saved => ("Saved SQL", Some("⌘S saves")),
                        Side::History => ("History: every statement run here", None),
                        Side::Explorer => ("The database's objects", None),
                    };
                    section(id, which, label, work && self.side == side, palette)
                        .tooltip(tip(said, keys, self.appearance))
                        .on_click(cx.listener(move |shell, _, window, cx| {
                            shell.show_side(side, window, cx);
                        }))
                }),
            )
            .children(self.has_admin().then(|| self.rail_admin(palette, cx)))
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

    /// The SQL section's list: the explorer.
    pub(super) fn list(&self, palette: &Palette) -> impl IntoElement {
        div()
            .w(px(LIST))
            .flex_none()
            .h_full()
            .bg(rgb(palette.tree))
            .border_r_1()
            .border_color(rgb(palette.border))
            // Entity handles are cheap references.
            .map(|d| match self.side {
                Side::Explorer => d.child(self.explorer.clone()),
                Side::Saved => d.child(self.saved_sql.clone()),
                Side::History => d.child(self.history.clone()),
            })
    }

    /// Tabs, the toolbar, and the active tab's editor over its results.
    pub(super) fn work_area(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let Some(tab) = self.active_tab() else {
            return div().flex_1();
        };
        if tab.waiting.is_some() || tab.object.is_some() {
            return self.object_area(tab, palette, cx);
        }
        let accent = palette.focus;
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .relative()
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
                            .flex_grow(1.)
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
                            .flex_grow(1.)
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .relative()
                            .child(Self::panel_head(tab, palette, cx))
                            .child(div().flex_1().min_h_0().map(|d| match tab.panel {
                                // Entity handles are cheap references.
                                Panel::Result(_) => d.child(tab.shown().clone()),
                                Panel::Plan => d.child(tab.plan.clone()),
                            }))
                            .children(self.carried_card(tab, palette, cx)),
                    ),
            )
            // Over the toolbar, which can't run anything meanwhile, so
            // nothing below it moves.
            .children(self.lost_banner(palette, cx))
    }

    /// An object's tab: its view, or, not connected yet, how that goes.
    fn object_area(&self, tab: &QueryTab, palette: &Palette, cx: &Context<Self>) -> Div {
        // Neither the database's page nor a tab brought back has anything
        // to say before then.
        let unread = tab.waiting.is_some()
            || tab
                .object
                .as_ref()
                .is_some_and(super::ObjectTab::is_arrived);
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .relative()
            .child(self.tab_strip(palette, cx))
            .child(div().flex_1().min_h_0().w_full().map(|area| {
                if unread && self.link.connection().is_none() {
                    area.child(self.not_open(palette, cx))
                } else if let Some(object) = &tab.object {
                    area.child(object.element())
                } else {
                    // Read on the next frame.
                    area.bg(rgb(palette.work))
                }
            }))
            .children(self.lost_banner(palette, cx))
    }

    /// One tab per query. The active one joins the surface below it and
    /// carries the environment's colour along its top.
    fn tab_strip(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let edge = self
            .environment()
            .map_or(palette.accent, |e| palette.hue(e.hue));
        let appearance = self.appearance;
        let tabs = self.tabs.iter().enumerate().map(|(index, tab)| {
            let here = index == self.active;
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
                .child(tab_mark(tab, palette, cx))
                .child(
                    div().truncate().when(tab.preview, Styled::italic).child(
                        tab.title
                            .clone()
                            .unwrap_or_else(|| SharedString::from(format!("Query {}", tab.number))),
                    ),
                )
                .children(tab_beside(tab, palette, cx))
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
    /// Where the database's page will be: connecting, or why it couldn't,
    /// with what to press.
    fn not_open(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let (_, said) = self.connection_state(palette);
        div()
            .size_full()
            .px(px(20.))
            .py(px(S4))
            .flex()
            .flex_col()
            .items_start()
            .gap(px(S3))
            .bg(rgb(palette.code.current_line))
            .text_color(rgb(palette.work_text))
            .child(div().headline().child(self.label()))
            .child(div().body().text_color(rgb(palette.muted)).child(said))
            .when(matches!(self.link, Link::Failed { .. }), |d| {
                d.child(self.connect_again(palette, cx))
            })
    }

    /// Not connected: Reconnect, or for a connection that asks for its
    /// password each time, the field to type it in and Connect.
    fn connect_again(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        match &self.asked {
            Some((field, _)) => div()
                .flex()
                .items_center()
                .gap(px(S2))
                .child(div().w(px(220.)).child(field.clone()))
                .child(
                    Button::new("connect-asked", "Connect")
                        .kind(Kind::Primary)
                        .render(palette)
                        .on_click(cx.listener(|shell, _, _, cx| shell.connect_asked(cx))),
                ),
            None => div().child(
                Button::new("reconnect", "Reconnect")
                    .kind(Kind::Secondary)
                    .render(palette)
                    .on_click(cx.listener(|shell, _, _, cx| shell.reconnect(cx))),
            ),
        }
    }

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
            Link::Failed { .. } => div()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_color(rgb(palette.muted))
                .child(icon(Icon::Alert, ICON, palette.amber))
                .child("Not connected. Completion uses a sample catalog until you connect."),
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
            .children(self.transaction_marker(running, palette, cx))
            .when(connected && self.ai_on(cx), |bar| {
                // ⇧⌘I, where it can be seen: the bar above the statement.
                bar.child(
                    Button::new("edit-with-ai", "Edit with AI")
                        .kind(Kind::Quiet)
                        .icon(Icon::Sparkle)
                        .keys("⇧⌘I")
                        .small()
                        .render(palette)
                        .on_click(cx.listener(|_, _, window, cx| {
                            window.dispatch_action(Box::new(EditWithAi), cx);
                        })),
                )
            })
            .when(connected, |bar| {
                // ⌘S, for those who don't know it: saves under the tab's
                // name, asking for one the first time.
                bar.child(
                    Button::new("save-sql", "Save")
                        .kind(Kind::Quiet)
                        .icon(Icon::Bookmark)
                        .keys("⌘S")
                        .small()
                        .render(palette)
                        .on_click(cx.listener(|_, _, window, cx| {
                            window.dispatch_action(Box::new(SaveSql), cx);
                        })),
                )
            })
            .when(matches!(self.link, Link::Failed { .. }), |bar| {
                bar.child(self.connect_again(palette, cx))
            })
            .child(div().flex_1())
            // With other environments, the way to the same query there;
            // else which connection and login it runs as.
            .map(|bar| match self.same_query_on(palette, cx) {
                Some(strip) => bar.child(strip),
                None => bar.children(context.map(|context| {
                    div()
                        .small()
                        .truncate()
                        .text_color(rgb(palette.muted))
                        .child(context)
                })),
            })
    }

    /// The person's transaction, once they typed BEGIN: how long and how
    /// much, with Commit and Roll back. Nothing while there is none.
    fn transaction_marker(
        &self,
        running: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<Div> {
        self.link.connection()?;
        let state = self.txn.state();
        let (words, warns) = self.txn.words(std::time::Instant::now())?;
        let failed = state == sequelizer_engine::Transaction::Failed;
        // A tinted pill: amber while open, its words red once it has sat
        // idle too long, all red once it failed.
        let (ground, ink) = match (failed, warns) {
            (true, _) => (palette.removed, palette.danger),
            (false, true) => (palette.pending, palette.danger),
            (false, false) => (palette.pending, palette.warning),
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(S2))
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .min_w_0()
                        .px(px(S2))
                        .py(px(2.))
                        .rounded(px(RADIUS_SMALL))
                        .bg(rgb(ground))
                        .small()
                        .tabular()
                        .text_color(rgb(ink))
                        .child(div().size(px(7.)).rounded_full().bg(rgb(ink)).flex_none())
                        .child(div().truncate().child(words)),
                )
                .when(!failed, |d| {
                    d.child(
                        Button::new("commit", "Commit")
                            .kind(Kind::Secondary)
                            .small()
                            .disabled(running)
                            .render(palette)
                            .on_click(cx.listener(|shell, _, _, cx| shell.run_own("COMMIT", cx))),
                    )
                })
                .child(
                    Button::new("rollback", "Roll back")
                        .kind(Kind::Secondary)
                        .small()
                        .disabled(running)
                        .render(palette)
                        .on_click(cx.listener(|shell, _, _, cx| shell.run_own("ROLLBACK", cx))),
                ),
        )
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

    /// The panel's tabs: a Result per statement, and Plan once asked for.
    fn panel_tabs(tab: &QueryTab, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let running = tab.running.is_some();
        let several = tab.batch.is_several();
        let result_tabs = (0..tab.batch.len().max(1)).map(|index| {
            let label: SharedString = if several {
                tab.batch.label(index, running).into()
            } else {
                "Result".into()
            };
            let reached = !several || tab.batch.reached(index);
            panel_tab(Panel::Result(index), label, reached, tab.panel, palette, cx)
        });
        div()
            .h_full()
            .flex()
            .children(result_tabs)
            .when(tab.plan.read(cx).has_anything(), |d| {
                d.child(panel_tab(
                    Panel::Plan,
                    "Plan".into(),
                    true,
                    tab.panel,
                    palette,
                    cx,
                ))
            })
    }

    /// The results panel's header: the results and the plan on the left,
    /// what the result holds on the right.
    fn panel_head(tab: &QueryTab, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let shown = tab.shown().read(cx).summary();
        let (countable, counting) = shown
            .as_ref()
            .filter(|_| matches!(tab.panel, Panel::Result(_)))
            .map_or((false, false), |s| (s.countable, s.counting));
        let running = tab.running.is_some();
        let (summary, failed) = match tab.panel {
            // A run of several sums itself up; one statement, its result.
            Panel::Result(_) => tab
                .batch
                .words(running)
                .map(|(text, failed)| (Some(text), failed))
                .or_else(|| shown.map(|s| (Some(s.text), s.failed)))
                .unwrap_or((None, false)),
            // The plan says what it found in its own facts row.
            Panel::Plan => (None, false),
        };
        let results = tab.shown().downgrade();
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
            .child(Self::panel_tabs(tab, palette, cx))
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
    /// The status bar's light and words for the connection.
    fn connection_state(&self, palette: &Palette) -> (u32, String) {
        match (&self.link, self.reconnecting()) {
            (_, Some(attempt)) => (
                palette.warning,
                format!("Reconnecting… try {attempt} of {}", super::moving::TRIES),
            ),
            (Link::Connecting { .. }, None) => (palette.amber, "Connecting…".to_owned()),
            (Link::Open { connection, .. }, None) => (
                palette.ok,
                format!(
                    "{} {}",
                    connection.capabilities().dialect.display_name(),
                    connection.version()
                ),
            ),
            (Link::Failed { message, .. }, None) => {
                (palette.danger, format!("Couldn’t connect: {message}"))
            }
        }
    }

    pub(super) fn status_bar(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let (light, state) = self.connection_state(palette);
        let card_open = self.moving.card.is_some();
        let environment = self.environment().map(|environment| {
            div()
                .flex()
                .items_center()
                .gap(px(S3))
                .child(separator(palette))
                .child(
                    div()
                        .semibold()
                        .text_color(rgb(palette.hue(environment.hue)))
                        .child(environment.name.to_string()),
                )
        });
        // Work's facts (the last run, edits, the cursor) aren't Admin's.
        let tab = self.active_tab().filter(|_| !self.off_work());
        let last = tab.and_then(|tab| match (&tab.running, tab.last) {
            (Some(_), _) => Some(("Running…".to_owned(), palette.accent)),
            (None, Some(last)) if last.failed => Some((
                format!("Failed after {}", units::duration(last.took)),
                palette.danger,
            )),
            (None, Some(last)) => Some((last_words(last), palette.status_text)),
            (None, None) => None,
        });
        let pending = tab.and_then(|tab| Self::pending_edits(tab, palette, cx));
        // An object's tab has no editor showing, so no cursor to place.
        let cursor = tab.filter(|tab| tab.object.is_none()).map(|tab| {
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
            .when(self.reconnecting().is_some(), |d| {
                d.bg(rgb(palette.pending)).text_color(rgb(palette.warning))
            })
            .child(
                div()
                    .relative()
                    .min_w_0()
                    .child(
                        div()
                            .id("connection-status")
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .min_w_0()
                            .px(px(6.))
                            .mx(px(-6.))
                            .rounded(px(RADIUS))
                            .cursor_pointer()
                            .when(card_open, |d| d.bg(rgb(palette.hover_side)))
                            .hover(|s| s.bg(rgb(palette.hover_side)))
                            .child(dot(light, 7.))
                            .child(div().truncate().child(state))
                            .on_click(cx.listener(|shell, _, _, cx| shell.toggle_card(cx))),
                    )
                    .children(self.connection_card(palette, cx)),
            )
            .children(environment)
            .child(div().flex_1())
            .children(
                last.filter(|_| pending.is_none())
                    .map(|(text, ink)| div().text_color(rgb(ink)).child(text)),
            )
            .children(pending)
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

impl Shell {
    /// A table's edits waiting to be committed: how many, and the way to
    /// review or drop them.
    fn pending_edits(tab: &QueryTab, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let view = tab.object.as_ref()?.table()?;
        let edits = tab.results.read(cx).edits().counts().edits();
        if edits == 0 {
            return None;
        }
        let count = u64::try_from(edits).unwrap_or(u64::MAX);
        // Entity handles are cheap references, one for each button.
        let (review, results) = (view.clone(), tab.results.clone());
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(S2))
                .child(
                    div()
                        .semibold()
                        .text_color(rgb(palette.warning))
                        .child(format!("{} pending", units::count(count, "edit", "edits"))),
                )
                .child(
                    Button::new("edits-review", "Review & commit…")
                        .kind(Kind::Primary)
                        .small()
                        .render(palette)
                        .on_click(move |_, window, cx| {
                            review.update(cx, |view, cx| view.open_review(window, cx));
                        }),
                )
                .child(
                    Button::new("edits-discard", "Discard")
                        .kind(Kind::Secondary)
                        .small()
                        .render(palette)
                        .on_click(move |_, _, cx| {
                            results.update(cx, ResultGrid::discard_edits);
                        }),
                ),
        )
    }
}

/// What a tab is, before its title: a query's icon, quiet, in the accent
/// while it runs and with a small red dot after it failed; a table's kind
/// mark, as in the explorer.
fn tab_mark(tab: &QueryTab, palette: &Palette, cx: &gpui::App) -> gpui::AnyElement {
    if let Some(object) = &tab.object {
        let (which, ink) = object.mark(palette, cx);
        return icon(which, ICON_SMALL, ink).into_any_element();
    }
    if let Some(waiting) = &tab.waiting {
        let (which, ink) = super::kind_mark(waiting.kind, palette);
        return icon(which, ICON_SMALL, ink).into_any_element();
    }
    let running = tab.running.is_some();
    let failed = tab.last.is_some_and(|last| last.failed) && !running;
    let ink = if running {
        palette.accent
    } else {
        palette.muted
    };
    div()
        .relative()
        .flex_none()
        .child(icon(Icon::Code, ICON_SMALL, ink))
        .when(failed, |d| {
            d.child(
                div()
                    .absolute()
                    .top(px(-2.))
                    .right(px(-3.))
                    .size(px(5.))
                    .rounded_full()
                    .bg(rgb(palette.danger)),
            )
        })
        .into_any_element()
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
    let hover = palette.rail_hover;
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
        .child(icon(
            which,
            ICON_RAIL,
            if active { ink } else { palette.rail_ink },
        ))
        .child(label)
}

/// One of the results panel's tabs: the shown one semibold over an
/// accent line, the others quiet. A statement that never ran (`reached`
/// false) is named but can't be shown.
fn panel_tab(
    panel: Panel,
    label: SharedString,
    reached: bool,
    shown: Panel,
    palette: &Palette,
    cx: &Context<Shell>,
) -> impl IntoElement {
    let here = panel == shown;
    let strong = palette.work_text;
    let id = match panel {
        Panel::Result(index) => ElementId::NamedInteger(
            "result-tab".into(),
            u64::try_from(index).unwrap_or(u64::MAX),
        ),
        Panel::Plan => "plan-tab".into(),
    };
    div()
        .id(id)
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
        .when(!here && reached, |d| {
            d.text_color(rgb(palette.muted))
                .hover(move |s| s.text_color(rgb(strong)))
                .on_click(cx.listener(move |shell, _, _, cx| shell.show_panel(panel, cx)))
        })
        .when(!reached, |d| {
            d.cursor_default()
                .text_color(rgb(palette.muted))
                .opacity(0.6)
        })
        .child(label)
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

/// What a tab says beside its title: where carried SQL came from ("from
/// staging"), or a comparison's two environments.
fn tab_beside(tab: &QueryTab, palette: &Palette, cx: &gpui::App) -> Option<Div> {
    tab.arrived
        .as_ref()
        .map(|arrived| format!("from {}", arrived.from))
        .or_else(|| tab.object.as_ref().and_then(|o| o.between(cx)))
        .map(|beside| {
            div()
                .flex_none()
                .caption()
                .text_color(rgb(palette.muted))
                .child(beside)
        })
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
