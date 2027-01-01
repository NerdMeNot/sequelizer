//! The pieces every screen is built from: buttons, icon buttons, key
//! chips, badges, captions, tooltips and popover depth. Each has its rest,
//! hover and pressed look defined here once, from the palette and the
//! type table, so the same thing looks the same everywhere.

use gpui::{
    AnyView, App, AppContext as _, BoxShadow, Context, Deferred, Div, ElementId, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, ParentElement as _, Point,
    Render, SharedString, Stateful, StatefulInteractiveElement as _, Styled, Svg, Window, anchored,
    deferred, div, point, prelude::FluentBuilder as _, px, rgb, rgba, svg,
};

use crate::assets::Icon;
use crate::theme::size::{
    CONTROL, CONTROL_SMALL, HAIR, ICON, ICON_BUTTON, ICON_SMALL, RADIUS, RADIUS_SMALL, S1, S2, S3,
    TIGHT,
};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};

/// An icon in `color`, `size` px square.
pub fn icon(icon: Icon, size: f32, color: u32) -> Svg {
    svg()
        .path(icon.path())
        .size(px(size))
        .flex_none()
        .text_color(rgb(color))
}

/// Sequelizer's mark, `height` points high, in the app's own green.
pub fn mark(height: f32, palette: &Palette) -> Svg {
    /// The bird is taller than it is wide.
    const WIDE: f32 = 701.3 / 821.6;
    svg()
        .path(crate::assets::mark(height))
        .h(px(height))
        .w(px(height * WIDE))
        .flex_none()
        .text_color(rgb(palette.accent))
}

/// What a button does, which decides how loud it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The one thing the screen is for (Run, Save & connect). At most one.
    Primary,
    /// Everything else a person may well press.
    Secondary,
    /// Present but quiet: toolbars, rows' actions.
    Quiet,
}

/// A button, built by value: `Button::new("run", "Run").primary().icon(…)`.
#[derive(Debug, Clone)]
pub struct Button {
    id: ElementId,
    label: SharedString,
    kind: Kind,
    icon: Option<Icon>,
    keys: Option<&'static str>,
    small: bool,
    disabled: bool,
    /// The icon goes after the label: a ▾ that opens a menu.
    trailing: bool,
}

impl Button {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            kind: Kind::Secondary,
            icon: None,
            keys: None,
            small: false,
            disabled: false,
            trailing: false,
        }
    }

    #[must_use]
    pub const fn kind(mut self, kind: Kind) -> Self {
        self.kind = kind;
        self
    }

    #[must_use]
    pub const fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// The shortcut, shown in a chip after the label: "⌘↵".
    #[must_use]
    pub const fn keys(mut self, keys: &'static str) -> Self {
        self.keys = Some(keys);
        self
    }

    /// A chevron after the label: the button opens a menu.
    #[must_use]
    pub const fn menu(mut self) -> Self {
        self.icon = Some(Icon::ChevronDown);
        self.trailing = true;
        self
    }

    #[must_use]
    pub const fn small(mut self) -> Self {
        self.small = true;
        self
    }

    #[must_use]
    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// The element; the caller adds `on_click`.
    pub fn render(self, palette: &Palette) -> Stateful<Div> {
        let (fill, ink, edge, hover, pressed) = match self.kind {
            Kind::Primary => (
                Some(palette.accent),
                palette.on_accent,
                None,
                Some(palette.accent),
                Some(palette.chip_text),
            ),
            Kind::Secondary => (
                Some(palette.work),
                palette.work_text,
                Some(palette.strong),
                Some(palette.hover),
                Some(palette.line),
            ),
            Kind::Quiet => (
                None,
                palette.muted,
                None,
                Some(palette.hover),
                Some(palette.line),
            ),
        };
        let loud = self.kind == Kind::Primary;
        let height = if self.small { CONTROL_SMALL } else { CONTROL };
        let enabled = !self.disabled;
        div()
            .id(self.id)
            .h(px(height))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(TIGHT))
            .px(px(if self.small { S2 } else { S3 }))
            .rounded(px(RADIUS))
            .small()
            .medium()
            .whitespace_nowrap()
            .text_color(rgb(ink))
            .when_some(fill, |d, fill| d.bg(rgb(fill)))
            .when_some(edge, |d, edge| d.border_1().border_color(rgb(edge)))
            .when(loud, |d| d.shadow(button_shadow(palette)))
            .when(enabled, |d| {
                d.cursor_pointer()
                    .when_some(hover, |d, hover| {
                        // A loud button brightens; a quiet one gains a ground.
                        if loud {
                            d.hover(|s| s.opacity(0.92))
                        } else {
                            d.hover(move |s| s.bg(rgb(hover)))
                        }
                    })
                    .when_some(pressed, |d, pressed| d.active(move |s| s.bg(rgb(pressed))))
            })
            .when(self.disabled, |d| d.opacity(0.45))
            .when_some(self.icon.filter(|_| !self.trailing), |d, which| {
                d.child(icon(which, if self.small { ICON_SMALL } else { 14. }, ink))
            })
            .child(self.label)
            .when_some(self.icon.filter(|_| self.trailing), |d, which| {
                d.child(icon(which, if self.small { ICON_SMALL } else { 14. }, ink))
            })
            .when_some(self.keys, |d, keys| d.child(keys_chip(keys, palette, loud)))
    }
}

/// A square button holding one icon, quiet until hovered.
pub fn icon_button(
    id: impl Into<ElementId>,
    which: Icon,
    color: u32,
    palette: &Palette,
) -> Stateful<Div> {
    let hover = palette.hover_side;
    let pressed = palette.line;
    div()
        .id(id)
        .size(px(ICON_BUTTON))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(RADIUS))
        .cursor_pointer()
        .hover(move |s| s.bg(rgb(hover)))
        .active(move |s| s.bg(rgb(pressed)))
        .child(icon(which, ICON, color))
}

/// A shortcut in a chip: "⌘↵". On a loud button the chip is a lighter
/// shade of it; elsewhere a ground under the keys.
pub fn keys_chip(keys: impl Into<SharedString>, palette: &Palette, on_loud: bool) -> Div {
    let (ground, ink) = if on_loud {
        (rgba(0xFFFF_FF2E), rgb(palette.on_accent))
    } else {
        (rgb(palette.line), rgb(palette.muted))
    };
    div()
        .px(px(S1))
        .rounded(px(RADIUS_SMALL))
        .bg(ground)
        .micro()
        .medium()
        .text_color(ink)
        .child(keys.into())
}

/// A word in its own colour with an outline: the environment's name.
pub fn badge(text: impl Into<SharedString>, color: u32) -> Div {
    div()
        .flex_none()
        .px(px(TIGHT))
        .rounded(px(RADIUS_SMALL))
        .border_1()
        .border_color(rgb(color))
        .micro()
        .semibold()
        .text_color(rgb(color))
        .child(text.into())
}

/// An environment's name on a tint of its colour. The ink stays the
/// text's own, so every hue reads as well as the next, and the tint lies
/// on the page's own colour, so it stays clean on any bar.
pub fn environment_pill(name: impl Into<SharedString>, hue: u32, palette: &Palette) -> Div {
    let tint: Hsla = rgb(hue).into();
    let ground: Hsla = rgb(palette.page).into();
    div()
        .flex_none()
        .px(px(S2))
        .py(px(HAIR))
        .rounded(px(RADIUS_SMALL))
        .bg(ground.blend(tint.opacity(0.18)))
        .caption()
        .medium()
        .text_color(rgb(palette.work_text))
        .child(name.into())
}

/// [`environment_pill`] in a window's bar, now that one window goes from
/// one environment to another: a protected one is filled with its colour.
pub fn environment_mark(
    name: impl Into<SharedString>,
    hue: u32,
    protected: bool,
    palette: &Palette,
) -> Div {
    if protected {
        environment_pill(name, hue, palette)
            .bg(rgb(hue))
            .text_color(rgb(palette.work))
    } else {
        environment_pill(name, hue, palette)
    }
}

/// A coloured dot: a state at a glance, always beside words saying it.
pub fn dot(color: u32, size: f32) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .rounded_full()
        .bg(rgb(color))
}

/// The barest shadow: a loud button, a picked segment. It sits on the
/// surface rather than above it.
pub fn button_shadow(palette: &Palette) -> Vec<BoxShadow> {
    let color: Hsla = rgba(palette.shadow).into();
    vec![BoxShadow {
        inset: false,
        color: color.opacity(color.a * 0.5),
        offset: point(px(0.), px(1.)),
        blur_radius: px(2.),
        spread_radius: px(0.),
    }]
}

/// The shadow of a popover or menu.
pub fn popover_shadow(palette: &Palette) -> Vec<BoxShadow> {
    let color: Hsla = rgba(palette.shadow).into();
    vec![
        BoxShadow {
            inset: false,
            color,
            offset: point(px(0.), px(12.)),
            blur_radius: px(30.),
            spread_radius: px(0.),
        },
        BoxShadow {
            inset: false,
            color: color.opacity(color.a * 0.6),
            offset: point(px(0.), px(1.)),
            blur_radius: px(3.),
            spread_radius: px(0.),
        },
    ]
}

/// A tooltip: what the control does and its shortcut.
pub struct Tip {
    text: SharedString,
    keys: Option<&'static str>,
}

impl Render for Tip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        div()
            .debug_selector(|| "tip".to_owned())
            .ui()
            .flex()
            .items_center()
            .gap(px(TIGHT))
            .px(px(S2))
            .py(px(S1))
            .rounded(px(RADIUS))
            .bg(rgb(palette.tip))
            .shadow(popover_shadow(palette))
            .small()
            .text_color(rgb(palette.tip_text))
            // A cheap reference to the text.
            .child(self.text.clone())
            .when_some(self.keys, |d, keys| {
                d.child(div().text_color(rgb(palette.muted)).child(keys))
            })
    }
}

/// Builds a tooltip for `.tooltip(…)`.
pub fn tip(
    text: impl Into<SharedString>,
    keys: Option<&'static str>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    move |_, cx| {
        cx.new(|_| Tip {
            // A cheap reference: each showing gets its own.
            text: text.clone(),
            keys,
        })
        .into()
    }
}

/// A menu's panel: what a right-click or a ▾ opens. Its items are
/// [`menu_row`]s and [`menu_rule`]s.
pub fn menu_panel(palette: &Palette) -> Div {
    div()
        .min_w(px(220.))
        .p(px(S1))
        .flex()
        .flex_col()
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.work))
        .shadow(popover_shadow(palette))
        .body()
        .text_color(rgb(palette.work_text))
}

/// What lies under an open menu: the whole window, so a press anywhere
/// else, the button that opened it included, only closes it. The menu is
/// drawn over it, with a higher priority.
pub fn backdrop<V: 'static>(
    window: &Window,
    cx: &Context<V>,
    close: impl Fn(&mut V, &mut Context<V>) + Copy + 'static,
) -> Deferred {
    let size = window.viewport_size();
    let pressed = || {
        cx.listener(move |view: &mut V, _: &MouseDownEvent, _, cx| {
            cx.stop_propagation();
            close(view, cx);
        })
    };
    deferred(
        anchored().position(Point::default()).child(
            div()
                .occlude()
                .w(size.width)
                .h(size.height)
                .on_mouse_down(MouseButton::Left, pressed())
                .on_mouse_down(MouseButton::Right, pressed()),
        ),
    )
}

/// One thing a menu does, with its shortcut at the right when it has
/// one. A disabled row is muted and does nothing.
pub fn menu_row(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    keys: Option<&'static str>,
    enabled: bool,
    palette: &Palette,
) -> Stateful<Div> {
    div()
        .id(id)
        // A long menu scrolls: its rows aren't squeezed to fit.
        .flex_none()
        .h(px(24.))
        .px(px(S2))
        .flex()
        .items_center()
        .gap(px(S3))
        .rounded(px(RADIUS_SMALL))
        .when(enabled, |d| {
            d.cursor_pointer().hover(|s| s.bg(rgb(palette.hover)))
        })
        .when(!enabled, |d| d.text_color(rgb(palette.muted)))
        .child(div().flex_1().whitespace_nowrap().child(label.into()))
        .children(keys.map(|keys| div().small().text_color(rgb(palette.muted)).child(keys)))
}

/// One of a few things to pick in a popover, the one in use ticked, with
/// what tells it from the others at the right.
pub fn pick_row(
    id: impl Into<ElementId>,
    name: impl Into<SharedString>,
    about: impl Into<SharedString>,
    on: bool,
    palette: &Palette,
) -> Stateful<Div> {
    let hover = palette.hover;
    div()
        .id(id)
        .h(px(30.))
        .flex_none()
        .px(px(S2))
        .flex()
        .items_center()
        .gap(px(S2))
        .rounded(px(RADIUS))
        .cursor_pointer()
        .when(on, |d| d.bg(rgb(palette.chip)))
        .hover(move |s| s.bg(rgb(hover)))
        .child(div().size(px(ICON_SMALL)).flex_none().when(on, |d| {
            d.child(icon(Icon::Check, ICON_SMALL, palette.accent))
        }))
        .child(div().flex_1().min_w_0().truncate().child(name.into()))
        .child(
            div()
                .caption()
                .tabular()
                .text_color(rgb(palette.muted))
                .child(about.into()),
        )
}

/// A line between groups of a menu's rows.
pub fn menu_rule(palette: &Palette) -> Div {
    div().h(px(1.)).my(px(S1)).bg(rgb(palette.line))
}

/// A row of choices, one picked: the picked one is raised on the track.
/// A choice with a colour (an environment) shows it as a dot, and the
/// picked one takes it for its words. `id` names the track, so
/// several on one screen keep their choices apart.
pub fn segmented<V: 'static, T: Copy + PartialEq + 'static, S: Into<SharedString>>(
    palette: &Palette,
    id: impl Into<ElementId>,
    choices: impl IntoIterator<Item = (T, S, Option<u32>)>,
    picked: T,
    cx: &Context<V>,
    on_pick: impl Fn(&mut V, T, &mut Window, &mut Context<V>) + Copy + 'static,
) -> Stateful<Div> {
    segmented_with(S3, palette, id, choices, picked, cx, on_pick)
}

/// The same with `room` beside each word, for a narrow place.
pub fn segmented_with<V: 'static, T: Copy + PartialEq + 'static, S: Into<SharedString>>(
    room: f32,
    palette: &Palette,
    id: impl Into<ElementId>,
    choices: impl IntoIterator<Item = (T, S, Option<u32>)>,
    picked: T,
    cx: &Context<V>,
    on_pick: impl Fn(&mut V, T, &mut Window, &mut Context<V>) + Copy + 'static,
) -> Stateful<Div> {
    let muted = palette.muted;
    let strong = palette.work_text;
    let id = id.into();
    // Each choice's selector keeps the track's name.
    let track = id.clone();
    div()
        .id(id)
        .flex()
        .flex_none()
        .gap(px(HAIR))
        .p(px(HAIR))
        .rounded(px(RADIUS))
        .bg(rgb(palette.hover_side))
        .children(
            choices
                .into_iter()
                .enumerate()
                .map(move |(at, (value, text, color))| {
                    let on = value == picked;
                    let track = track.clone();
                    div()
                        .id(at)
                        .debug_selector(move || format!("{track}-{at}"))
                        .h(px(24.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(TIGHT))
                        .px(px(room))
                        .rounded(px(RADIUS_SMALL))
                        .cursor_pointer()
                        .small()
                        .medium()
                        .when(on, |d| {
                            d.bg(rgb(palette.raised))
                                .text_color(rgb(color.unwrap_or(strong)))
                                .shadow(button_shadow(palette))
                        })
                        .when(!on, |d| {
                            d.text_color(rgb(muted))
                                .hover(move |s| s.text_color(rgb(strong)))
                        })
                        .children(color.map(|color| dot(color, 7.)))
                        .child(text.into())
                        .on_click(cx.listener(move |view, _, window, cx| {
                            on_pick(view, value, window, cx);
                        }))
                }),
        )
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui::{Modifiers, TestAppContext, point};

    use super::*;

    struct Marked;

    impl Render for Marked {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("mark")
                .size_full()
                .on_click(|_, _, _| {})
                .tooltip(tip("Oct: 515", None))
        }
    }

    /// A bar's tooltip came up over the menu its press had just opened, as
    /// the pointer had rested there for less than it waits.
    #[gpui::test]
    fn a_press_ends_the_wait_for_a_tooltip(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| Marked);
        let shown = |cx: &mut gpui::VisualTestContext| {
            cx.executor().advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
            cx.debug_bounds("tip").is_some()
        };
        cx.simulate_mouse_move(point(px(20.), px(20.)), None, Modifiers::none());
        cx.simulate_click(point(px(20.), px(20.)), Modifiers::none());
        assert!(!shown(cx));
        cx.simulate_mouse_move(point(px(30.), px(20.)), None, Modifiers::none());
        assert!(shown(cx), "resting there again shows it");
    }
}
