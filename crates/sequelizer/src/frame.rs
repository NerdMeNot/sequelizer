//! A window of the app. It holds one database connection completely, as
//! an IDE's window holds one project, or none: then it is Home, the
//! welcome window, where connections are made and kept. It shows one page
//! at a time: Home or the connection's workspace, or Settings, which comes
//! over whatever was shown and goes back to it with the bar's back button or esc. The connection stays open
//! while another page is shown; a page not drawn reads nothing.
//!
//! Light or dark is the app's (`theme::look`), read as each page draws.

use gpui::{
    AnyView, App, AppContext as _, ClickEvent, Context, Entity, EventEmitter, FocusHandle,
    Focusable as _, InteractiveElement as _, IntoElement, KeyBinding, ParentElement as _, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window,
    WindowControlArea, actions, div, px, rgb,
};

use crate::assets::Icon;
use crate::connect::{Ask, Connections};
use crate::local::Unkept;
use crate::settings::{self, Settings};
use crate::shell::Shell;
use crate::theme::size::{RADIUS_LARGE, S3, S4, TITLE_BAR};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, popover_shadow};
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
}

/// What closing asks a workspace about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closing {
    /// The whole window.
    Window,
    /// Only this connection's workspace.
    Connection,
    /// Every window, with the app.
    App,
    /// The database it is on, for another or the same one afresh.
    Database,
}

impl EventEmitter<PageEvent> for Shell {}
impl EventEmitter<PageEvent> for Connections {}

/// The page shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Home,
    Work,
    Settings,
}

impl Page {
    /// Whether it comes over another and goes back to it.
    const fn over(self) -> bool {
        matches!(self, Self::Settings)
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
    page: Page,
    /// Where a page that came over goes back to.
    back: Page,
    home: Entity<Connections>,
    /// The connection this window holds; `None` makes it Home.
    work: Option<Open>,
    /// Made on first visit and kept: a page Settings was on stays.
    settings: Option<Entity<Settings>>,
    /// Hears esc, whatever on the page has the keyboard.
    focus: FocusHandle,
    /// The Window menu ticks the window in front: made again as it changes.
    _activation: Subscription,
    _look: Subscription,
}

impl Frame {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let home = cx.new(|cx| Connections::new(window, cx));
        let this = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            this.update(cx, |frame, cx| frame.may_close(window, cx))
                // The frame is gone: nothing to keep the window for.
                .unwrap_or(true)
        });
        let activation = cx.observe_window_activation(window, |_, _, cx| {
            cx.defer(crate::windows::refresh_menus);
        });
        let look = cx.observe_window_appearance(window, |_, window, cx| {
            theme::follow(window.appearance(), cx);
        });
        Self {
            page: Page::Home,
            back: Page::Home,
            home,
            work: None,
            settings: None,
            focus: cx.focus_handle(),
            _activation: activation,
            _look: look,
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

    /// Whether Home shows something the person has yet to read: it is
    /// busy, or says why a connection couldn't be made.
    pub fn in_use(&self, cx: &App) -> bool {
        self.home.read(cx).in_use()
    }

    #[cfg(all(test, feature = "server-tests"))]
    pub const fn home(&self) -> &Entity<Connections> {
        &self.home
    }

    /// The workspace this window holds, shown.
    pub fn show_work(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Shell>> {
        // Entity handles are cheap references.
        let shell = self.shell()?.clone();
        self.go(Page::Work, window, cx);
        Some(shell)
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
            if let Opening::Open { saved, .. } = &opening {
                shell.update(cx, |shell, cx| shell.edited(saved, window, cx));
            }
            return shell;
        }
        let shell = cx.new(|cx| Shell::new(opening, window, cx));
        let events = cx.subscribe_in(&shell, window, |frame, _, event, window, cx| match *event {
            PageEvent::Leave => frame.leave(window, cx),
        });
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
        let settings = if let Some(settings) = &self.settings {
            settings.update(cx, |settings, cx| settings.show(page, window, cx));
            // Entity handles are cheap references.
            settings.clone()
        } else {
            let settings = cx.new(|cx| Settings::new(page, window, cx));
            // Entity handles are cheap references.
            self.settings = Some(settings.clone());
            settings
        };
        self.go(Page::Settings, window, cx);
        settings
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

    /// Whether the window is on a lake.
    pub fn on_lake(&self, cx: &App) -> bool {
        self.shell()
            .is_some_and(|shell| shell.read(cx).can().snapshots)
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
            // When it was last used may have changed since it was read.
            self.home
                .update(cx, |_, cx| Connections::reread(window, cx));
            self.go(Page::Home, window, cx);
        }
    }

    /// Home marks the saved connections that have a window.
    pub fn set_open(&self, open: Vec<i64>, cx: &mut Context<Self>) {
        self.home.update(cx, |home, cx| home.set_open(open, cx));
    }

    /// A saved connection or an environment changed: the list, and the
    /// workspace's own, are read again.
    pub fn reread(&self, window: &Window, cx: &mut Context<Self>) {
        if let Some(shell) = self.shell() {
            shell.update(cx, |shell, cx| shell.saved_again(cx));
        }
        self.home
            .update(cx, |_, cx| Connections::reread(window, cx));
    }

    /// Another window kept a dashboard.
    pub fn read_dashboards(&self, cx: &mut Context<Self>) {
        if let Some(shell) = self.shell() {
            shell.update(cx, |shell, cx| shell.read_dashboards(cx));
        }
    }

    /// Asks before quitting loses anything in this window; `None` where
    /// nothing would be.
    pub fn ask_to_quit(
        &self,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<impl Future<Output = bool> + use<>> {
        self.shell()?
            .update(cx, |shell, cx| shell.ask_before(Closing::App, window, cx))
    }

    /// Whether quitting now would lose anything in this window.
    pub fn would_lose(&self, cx: &App) -> bool {
        self.shell()
            .is_some_and(|shell| shell.read(cx).would_lose(cx))
    }

    /// The window's close button, or ⇧⌘W on Settings: a workspace that
    /// would lose something asks first.
    pub fn may_close(&self, window: &mut Window, cx: &mut App) -> bool {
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
            .child(div().body().semibold().child(title))
            .child(div().flex_1())
    }
}

impl Frame {
    /// Something wasn't kept in Sequelizer's own file: said over whatever
    /// is shown, until it is read.
    fn unkept(palette: &Palette, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let Unkept(why) = cx.try_global::<Unkept>()?;
        let said = format!(
            "Sequelizer couldn\u{2019}t write to its own file, so the last thing you did there \
             isn\u{2019}t kept: {why}."
        );
        Some(
            div()
                .debug_selector(|| "unkept".to_owned())
                .absolute()
                .right(px(S4))
                .bottom(px(S4))
                .w(px(420.))
                .p(px(S3))
                .flex()
                .items_center()
                .gap(px(S3))
                .rounded(px(RADIUS_LARGE))
                .border_1()
                .border_color(rgb(palette.border))
                .bg(rgb(palette.work))
                .shadow(popover_shadow(palette))
                .child(div().flex_1().min_w_0().small().child(said))
                .child(
                    Button::new("unkept-read", "OK")
                        .render(palette)
                        .debug_selector(|| "unkept-read".to_owned())
                        .on_click(|_, _, cx| {
                            if cx.has_global::<Unkept>() {
                                cx.remove_global::<Unkept>();
                            }
                            cx.refresh_windows();
                        }),
                ),
        )
    }
}

impl Render for Frame {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Entity handles are cheap references.
        let page: Option<AnyView> = match self.page {
            Page::Home => Some(self.home.clone().into()),
            Page::Work => self.shell().map(|shell| shell.clone().into()),
            Page::Settings => self.settings.clone().map(Into::into),
        };
        let palette = theme::palette(cx);
        let root = div().ui().relative().size_full().flex().flex_col();
        let unkept = Self::unkept(palette, cx);
        if !self.page.over() {
            return root.children(page).children(unkept);
        }
        root.key_context("Over")
            .track_focus(&self.focus)
            .on_action(cx.listener(|frame, _: &GoBack, window, cx| frame.go_back(window, cx)))
            .bg(rgb(palette.work))
            .child(self.bar(palette, cx))
            .child(div().flex_1().min_h_0().children(page))
            .children(unkept)
    }
}
