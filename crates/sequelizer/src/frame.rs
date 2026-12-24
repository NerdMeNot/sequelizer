//! A window of the app. It holds one database connection completely, as
//! an IDE's window holds one project, or none: then it is Home, the
//! welcome window, where connections are made and kept. It shows one page
//! at a time: Home or the connection's workspace, or Settings, Keyboard
//! Shortcuts and Licences, which come over whatever was shown and go back
//! to it with the bar's back button or esc. The connection stays open
//! while another page is shown; a page not drawn reads nothing.
//!
//! Light or dark is the app's: a page that switches it tells its frame,
//! which tells every window (`windows::look_everywhere`).

use gpui::{
    AnyView, App, AppContext as _, ClickEvent, Context, Entity, EventEmitter, FocusHandle,
    Focusable as _, InteractiveElement as _, IntoElement, KeyBinding, ParentElement as _, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window,
    WindowControlArea, actions, div, px, rgb,
};

use crate::assets::Icon;
use crate::connect::{Ask, Connections};
use crate::licences::Licences;
use crate::settings::{self, Settings};
use crate::shell::Shell;
use crate::shortcuts::Shortcuts;
use crate::theme::size::{S3, TITLE_BAR};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind};
use crate::windows::Opening;

actions!(frame, [GoBack]);

/// Esc on a page that came over another goes back to it.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", GoBack, Some("Over"))]);
}

/// What a page tells the frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageEvent {
    /// The person closed this connection's workspace.
    Leave,
    /// The person switched light or dark here.
    Looked(Appearance),
}

/// What closing asks a workspace about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closing {
    /// The whole window.
    Window,
    /// Only this connection's workspace.
    Connection,
}

impl EventEmitter<PageEvent> for Shell {}
impl EventEmitter<PageEvent> for Connections {}

/// The page shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Home,
    Work,
    Settings,
    Shortcuts,
    Licences,
}

impl Page {
    /// Pages that come over another and go back to it.
    const fn over(self) -> bool {
        matches!(self, Self::Settings | Self::Shortcuts | Self::Licences)
    }
}

/// The window's connection's workspace.
struct Open {
    /// The saved connection it works on; `None` for one opened from a URL
    /// or the development switches.
    saved: Option<i64>,
    shell: Entity<Shell>,
    _events: Subscription,
}

pub struct Frame {
    appearance: Appearance,
    page: Page,
    /// Where a page that came over goes back to.
    back: Page,
    home: Entity<Connections>,
    /// The connection this window holds; `None` makes it Home.
    work: Option<Open>,
    /// Made on first visit and kept: a page Settings was on stays.
    settings: Option<Entity<Settings>>,
    shortcuts: Option<Entity<Shortcuts>>,
    licences: Option<Entity<Licences>>,
    /// The keyboard's place on a page that takes no keys but esc.
    focus: FocusHandle,
    _events: Subscription,
    /// The Window menu ticks the window in front: made again as it changes.
    _activation: Subscription,
}

impl Frame {
    pub fn new(appearance: Appearance, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let home = cx.new(|cx| Connections::new(window, cx));
        if home.read(cx).appearance() != appearance {
            home.update(cx, |home, cx| home.set_look(appearance, cx));
        }
        let events = cx.subscribe_in(&home, window, |_, _, event, _, cx| {
            if let PageEvent::Looked(appearance) = *event {
                Self::looked(appearance, cx);
            }
        });
        let this = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            this.update(cx, |frame, cx| frame.may_close(window, cx))
                // The frame is gone: nothing to keep the window for.
                .unwrap_or(true)
        });
        let activation = cx.observe_window_activation(window, |_, _, cx| {
            cx.defer(crate::windows::refresh_menus);
        });
        Self {
            appearance,
            page: Page::Home,
            back: Page::Home,
            home,
            work: None,
            settings: None,
            shortcuts: None,
            licences: None,
            focus: cx.focus_handle(),
            _events: events,
            _activation: activation,
        }
    }

    /// Connections, asked to show `ask`.
    pub fn show_home(&mut self, ask: Ask, window: &mut Window, cx: &mut Context<Self>) {
        self.home.update(cx, |home, cx| home.show(ask, window, cx));
        self.go(Page::Home, window, cx);
    }

    /// The saved connection this window holds, if it holds one.
    pub fn saved(&self) -> Option<i64> {
        self.work.as_ref().and_then(|open| open.saved)
    }

    /// Whether this is Home: a window holding no connection.
    pub const fn is_home(&self) -> bool {
        self.work.is_none()
    }

    /// Whether Home is in the middle of something (a form, a check) that
    /// closing it would lose.
    pub fn busy(&self, cx: &App) -> bool {
        self.home.read(cx).busy()
    }

    /// The workspace for `opening`, in this window: the one it holds if it
    /// is the same saved connection, else a new one. Only a Home window is
    /// given a new connection (`windows::open_work` sees to it).
    pub fn open_work(
        &mut self,
        opening: Opening,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Shell> {
        let saved = opening.saved_id();
        if let Some(open) = self
            .work
            .as_ref()
            .filter(|w| saved.is_some() && w.saved == saved)
        {
            // Entity handles are cheap references.
            let shell = open.shell.clone();
            self.go(Page::Work, window, cx);
            return shell;
        }
        let shell = cx.new(|cx| Shell::new(opening, window, cx));
        let events = cx.subscribe_in(&shell, window, |frame, _, event, window, cx| match *event {
            PageEvent::Leave => frame.leave(window, cx),
            PageEvent::Looked(appearance) => Self::looked(appearance, cx),
        });
        if shell.read(cx).appearance() != self.appearance {
            let appearance = self.appearance;
            shell.update(cx, |shell, cx| shell.set_look(appearance, cx));
        }
        self.work = Some(Open {
            saved,
            // Entity handles are cheap references.
            shell: shell.clone(),
            _events: events,
        });
        cx.defer(crate::windows::tell_homes);
        self.go(Page::Work, window, cx);
        shell
    }

    /// Settings on `page`.
    pub fn show_settings(
        &mut self,
        page: settings::Page,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Settings> {
        let appearance = self.appearance;
        let settings = if let Some(settings) = &self.settings {
            settings.update(cx, |settings, cx| settings.show(page, window, cx));
            // Entity handles are cheap references.
            settings.clone()
        } else {
            let settings = cx.new(|cx| Settings::new(appearance, page, window, cx));
            // Entity handles are cheap references.
            self.settings = Some(settings.clone());
            settings
        };
        self.go(Page::Settings, window, cx);
        settings
    }

    /// Help › Keyboard Shortcuts.
    pub fn show_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Made each time: the AI's keys are listed only while it is on.
        let appearance = self.appearance;
        self.shortcuts = Some(cx.new(|cx| Shortcuts::new(appearance, cx)));
        self.go(Page::Shortcuts, window, cx);
    }

    /// Help › Licences.
    pub fn show_licences(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.licences.is_none() {
            let appearance = self.appearance;
            self.licences = Some(cx.new(|_| Licences::new(appearance)));
        }
        self.go(Page::Licences, window, cx);
    }

    /// Shows `page`, with the keyboard there and the window named for it.
    fn go(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if page.over() && !self.page.over() {
            self.back = self.page;
        }
        self.page = page;
        let title = match page {
            Page::Home | Page::Work => self.holds(cx),
            Page::Settings => SharedString::from("Settings"),
            Page::Shortcuts => SharedString::from("Keyboard Shortcuts"),
            Page::Licences => SharedString::from("Licences"),
        };
        window.set_window_title(&title);
        cx.defer(crate::windows::refresh_menus);
        match page {
            Page::Home => window.focus(&self.home.focus_handle(cx), cx),
            Page::Work => {
                if let Some(shell) = self.shell() {
                    shell.update(cx, |shell, cx| shell.focus_here(window, cx));
                }
            }
            Page::Settings => {
                if let Some(settings) = &self.settings {
                    window.focus(&settings.focus_handle(cx), cx);
                }
            }
            // Nothing there takes keys but esc, which the frame hears.
            Page::Shortcuts | Page::Licences => window.focus(&self.focus, cx),
        }
        cx.notify();
    }

    /// Back from a page that came over another.
    fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let back = match self.back {
            Page::Work if self.work.is_none() => Page::Home,
            back => back,
        };
        self.go(back, window, cx);
    }

    /// What this window holds, as its title and the Window menu say:
    /// its connection's name, or Home.
    pub fn holds(&self, cx: &App) -> SharedString {
        self.shell().map_or_else(
            || SharedString::from("Connections"),
            |shell| shell.read(cx).label(),
        )
    }

    /// Opens `table` in this window's workspace once it is connected.
    pub fn open_table(&self, table: (Box<str>, Box<str>), cx: &mut Context<Self>) {
        if let Some(shell) = self.shell() {
            shell.update(cx, |shell, cx| shell.open_table_when_connected(table, cx));
        }
    }

    /// Shows the workspace's tab numbered `number`.
    pub fn show_tab(&self, number: u32, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(shell) = self.shell() {
            shell.update(cx, |shell, cx| shell.show_tab_number(number, window, cx));
        }
    }

    /// The workspace this window holds, if any.
    pub fn workspace_view(&self) -> Option<&Entity<Shell>> {
        self.shell()
    }

    /// The connection this window's workspace holds, if it is connected.
    pub fn connection(&self, cx: &App) -> Option<crate::db::Connection> {
        // Another handle on the same connection.
        self.shell()?.read(cx).connection().cloned()
    }

    /// The workspace this window holds, by its view's id.
    pub fn workspace(&self) -> Option<gpui::EntityId> {
        self.shell().map(Entity::entity_id)
    }

    pub fn shell(&self) -> Option<&Entity<Shell>> {
        self.work.as_ref().map(|open| &open.shell)
    }

    /// The workspace closed: its connection goes with it, and so does the
    /// window, unless it is the last one, which becomes Home.
    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.work = None;
        cx.defer(crate::windows::tell_homes);
        if crate::windows::count(cx) > 1 {
            window.remove_window();
        } else {
            self.go(Page::Home, window, cx);
        }
    }

    /// Light or dark, switched on a page here: every window follows.
    fn looked(appearance: Appearance, cx: &mut Context<Self>) {
        cx.defer(move |cx| crate::windows::look_everywhere(appearance, cx));
    }

    /// Home marks the saved connections that have a window.
    pub fn set_open(&self, open: Vec<i64>, cx: &mut Context<Self>) {
        self.home.update(cx, |home, cx| home.set_open(open, cx));
    }

    /// Home reads the saved list again: a workspace changed one.
    pub fn reread(&self, window: &Window, cx: &mut Context<Self>) {
        self.home
            .update(cx, |_, cx| Connections::reread(window, cx));
    }

    /// Light or dark, for every page of this window.
    pub fn set_look(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        self.home
            .update(cx, |home, cx| home.set_look(appearance, cx));
        if let Some(open) = &self.work {
            open.shell
                .update(cx, |shell, cx| shell.set_look(appearance, cx));
        }
        if let Some(settings) = &self.settings {
            settings.update(cx, |settings, cx| settings.set_look(appearance, cx));
        }
        // Nothing kept on them: made again in the new look when next shown.
        self.shortcuts = None;
        self.licences = None;
        cx.notify();
    }

    /// The window's close button: a workspace with a transaction open asks
    /// first.
    fn may_close(&self, window: &mut Window, cx: &mut App) -> bool {
        self.work.as_ref().is_none_or(|open| {
            open.shell
                .update(cx, |shell, cx| shell.may_close(Closing::Window, window, cx))
        })
    }

    /// The bar over a page that came over another: the way back, and the
    /// page's name.
    fn bar(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let back: SharedString = match self.back {
            Page::Work => self
                .shell()
                .map_or_else(|| "Connections".into(), |shell| shell.read(cx).label()),
            _ => "Connections".into(),
        };
        let title = match self.page {
            Page::Settings => "Settings",
            Page::Shortcuts => "Keyboard Shortcuts",
            Page::Licences => "Licences",
            Page::Home | Page::Work => "",
        };
        div()
            .id("frame-bar")
            .window_control_area(WindowControlArea::Drag)
            .on_click(cx.listener(|_, event: &ClickEvent, window, _| {
                if event.click_count() == 2 {
                    window.titlebar_double_click();
                }
            }))
            .h(px(TITLE_BAR))
            .flex_none()
            .flex()
            .items_center()
            // The traffic lights, which the system draws, and room after.
            .pl(px(80.))
            .pr(px(S3))
            .bg(rgb(palette.title_bar))
            .border_b_1()
            .border_color(rgb(palette.border))
            .text_color(rgb(palette.title_text))
            .child(
                div().flex_1().flex().child(
                    Button::new("frame-back", back)
                        .kind(Kind::Quiet)
                        .icon(Icon::ChevronLeft)
                        .keys("esc")
                        .small()
                        .render(palette)
                        .on_click(cx.listener(|frame, _, window, cx| frame.go_back(window, cx))),
                ),
            )
            .child(div().semibold().child(title))
            .child(div().flex_1())
    }
}

impl Render for Frame {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Entity handles are cheap references.
        let page: Option<AnyView> = match self.page {
            Page::Home => Some(self.home.clone().into()),
            Page::Work => self.shell().map(|shell| shell.clone().into()),
            Page::Settings => self.settings.clone().map(Into::into),
            Page::Shortcuts => self.shortcuts.clone().map(Into::into),
            Page::Licences => self.licences.clone().map(Into::into),
        };
        let root = div().ui().size_full().flex().flex_col();
        if !self.page.over() {
            return root.children(page);
        }
        let palette = self.appearance.palette();
        root.key_context("Over")
            .track_focus(&self.focus)
            .on_action(cx.listener(|frame, _: &GoBack, window, cx| frame.go_back(window, cx)))
            .bg(rgb(palette.work))
            .child(self.bar(palette, cx))
            .child(div().flex_1().min_h_0().children(page))
    }
}
