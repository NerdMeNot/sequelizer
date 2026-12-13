//! The app's one window. It shows one page at a time: Connections (the
//! home), a workspace for each open connection, or Settings, Keyboard
//! Shortcuts and Licences, which come over whatever was shown and go back
//! to it with the bar's back button or esc. Open connections stay
//! connected while another page is shown; a page not drawn reads nothing.
//!
//! Light or dark is the window's: a page that switches it tells the frame,
//! which tells the others.

use gpui::{
    AnyView, App, AppContext as _, ClickEvent, Context, Entity, EntityId, EventEmitter,
    FocusHandle, Focusable as _, InteractiveElement as _, IntoElement, KeyBinding,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, WindowControlArea, actions, div, px, rgb,
};

use crate::assets::Icon;
use crate::launcher::{Ask, Launcher};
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
impl EventEmitter<PageEvent> for Launcher {}

/// The page shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Home,
    Work(EntityId),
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

/// An open connection's workspace.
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
    home: Entity<Launcher>,
    work: Vec<Open>,
    /// Made on first visit and kept: a page Settings was on stays.
    settings: Option<Entity<Settings>>,
    shortcuts: Option<Entity<Shortcuts>>,
    licences: Option<Entity<Licences>>,
    /// The keyboard's place on a page that takes no keys but esc.
    focus: FocusHandle,
    _events: Subscription,
}

impl Frame {
    pub fn new(window: &Window, cx: &mut Context<Self>) -> Self {
        // SEQUELIZER_DEV_DARK, for screenshots.
        let appearance = if std::env::var_os("SEQUELIZER_DEV_DARK").is_some() {
            Appearance::Dark
        } else {
            Appearance::default()
        };
        let home = cx.new(|cx| Launcher::new(window, cx));
        let events = cx.subscribe_in(&home, window, |frame, home, event, _, cx| {
            if let PageEvent::Looked(appearance) = *event {
                frame.look(appearance, home.entity_id(), cx);
            }
        });
        let this = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            this.update(cx, |frame, cx| frame.may_close(window, cx))
                // The frame is gone: nothing to keep the window for.
                .unwrap_or(true)
        });
        Self {
            appearance,
            page: Page::Home,
            back: Page::Home,
            home,
            work: Vec::new(),
            settings: None,
            shortcuts: None,
            licences: None,
            focus: cx.focus_handle(),
            _events: events,
        }
    }

    /// Connections, asked to show `ask`.
    pub fn show_home(&mut self, ask: Ask, window: &mut Window, cx: &mut Context<Self>) {
        self.home.update(cx, |home, cx| home.show(ask, window, cx));
        self.go(Page::Home, window, cx);
    }

    /// The workspace for `opening`: the one its saved connection already
    /// has, or a new one (a connection opened meanwhile is dropped: the
    /// workspace keeps its own).
    pub fn open_work(
        &mut self,
        opening: Opening,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Shell> {
        let saved = opening.saved_id();
        if let Some(open) = saved.and_then(|id| self.work.iter().find(|w| w.saved == Some(id))) {
            // Entity handles are cheap references.
            let shell = open.shell.clone();
            self.go(Page::Work(shell.entity_id()), window, cx);
            return shell;
        }
        let shell = cx.new(|cx| Shell::new(opening, window, cx));
        let events = cx.subscribe_in(
            &shell,
            window,
            |frame, shell, event, window, cx| match *event {
                PageEvent::Leave => frame.leave(shell.entity_id(), window, cx),
                PageEvent::Looked(appearance) => frame.look(appearance, shell.entity_id(), cx),
            },
        );
        if shell.read(cx).appearance() != self.appearance {
            let appearance = self.appearance;
            shell.update(cx, |shell, cx| shell.set_look(appearance, cx));
        }
        self.work.push(Open {
            saved,
            // Entity handles are cheap references.
            shell: shell.clone(),
            _events: events,
        });
        self.tell_home(cx);
        self.go(Page::Work(shell.entity_id()), window, cx);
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
        if self.shortcuts.is_none() {
            let appearance = self.appearance;
            self.shortcuts = Some(cx.new(|cx| Shortcuts::new(appearance, cx)));
        }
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
            Page::Home => SharedString::from("Connections"),
            Page::Work(id) => self.shell(id).map_or_else(
                || SharedString::from("Sequelizer"),
                |shell| shell.read(cx).label(),
            ),
            Page::Settings => SharedString::from("Settings"),
            Page::Shortcuts => SharedString::from("Keyboard Shortcuts"),
            Page::Licences => SharedString::from("Licences"),
        };
        window.set_window_title(&title);
        match page {
            Page::Home => window.focus(&self.home.focus_handle(cx), cx),
            Page::Work(id) => {
                if let Some(shell) = self.shell(id) {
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
            Page::Work(id) if self.shell(id).is_none() => Page::Home,
            back => back,
        };
        self.go(back, window, cx);
    }

    fn shell(&self, id: EntityId) -> Option<&Entity<Shell>> {
        self.work
            .iter()
            .map(|open| &open.shell)
            .find(|shell| shell.entity_id() == id)
    }

    /// A workspace closed: its connection goes with it, and the window
    /// shows another open one, or Connections.
    fn leave(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        self.work.retain(|open| open.shell.entity_id() != id);
        self.tell_home(cx);
        if self.page == Page::Work(id) {
            let next = self
                .work
                .last()
                .map_or(Page::Home, |open| Page::Work(open.shell.entity_id()));
            self.go(next, window, cx);
        }
    }

    /// Connections marks the saved connections open here.
    fn tell_home(&self, cx: &mut Context<Self>) {
        let open: Vec<i64> = self.work.iter().filter_map(|open| open.saved).collect();
        self.home.update(cx, |home, cx| home.set_open(open, cx));
    }

    /// Light or dark, switched on the page `from`, for every other page.
    fn look(&mut self, appearance: Appearance, from: EntityId, cx: &mut Context<Self>) {
        self.appearance = appearance;
        if self.home.entity_id() != from {
            self.home
                .update(cx, |home, cx| home.set_look(appearance, cx));
        }
        for open in self.work.iter().filter(|o| o.shell.entity_id() != from) {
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
        self.work.iter().all(|open| {
            open.shell
                .update(cx, |shell, cx| shell.may_close(Closing::Window, window, cx))
        })
    }

    /// The bar over a page that came over another: the way back, and the
    /// page's name.
    fn bar(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let back: SharedString = match self.back {
            Page::Work(id) => self
                .shell(id)
                .map_or_else(|| "Connections".into(), |shell| shell.read(cx).label()),
            _ => "Connections".into(),
        };
        let title = match self.page {
            Page::Settings => "Settings",
            Page::Shortcuts => "Keyboard Shortcuts",
            Page::Licences => "Licences",
            Page::Home | Page::Work(_) => "",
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
            Page::Work(id) => self.shell(id).map(|shell| shell.clone().into()),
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
