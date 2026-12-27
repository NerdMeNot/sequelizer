//! Sequelizer's own file couldn't be opened: said where the saved
//! connections would be, and never taken for a first run. Nothing in the
//! file is changed unless the person starts afresh, and then it is only
//! moved aside.

use gpui::{
    App, AppContext as _, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    PromptLevel, StatefulInteractiveElement as _, Styled as _, Window, div, px, rgb,
};

use super::Connections;
use crate::local::{self, Trouble};
use crate::theme::Palette;
use crate::theme::size::{S2, S3, S6};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind};

/// The widest its words run.
const WIDE: f32 = 520.;

impl Trouble {
    fn title(&self) -> &'static str {
        match self {
            Self::AnotherCopy => "Sequelizer is already open",
            Self::Broken { .. } => "Sequelizer couldn\u{2019}t open its own file",
        }
    }

    fn words(&self) -> String {
        match self {
            Self::AnotherCopy => "Another copy is running with your connections and history. Two at once could write over each other, so this one keeps its hands off. Use that one, or quit it and open this one again.".to_owned(),
            Self::Broken { why, .. } => format!(
                "Your connections, questions and history are in it, and it is left just as it is. What went wrong: {why}."
            ),
        }
    }
}

impl Connections {
    /// The page in the place of the saved connections, while there is
    /// trouble.
    pub(super) fn trouble_view(
        trouble: &Trouble,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let buttons = div().flex().gap(px(S2));
        let buttons = match trouble {
            Trouble::AnotherCopy => buttons.child(
                Button::new("trouble-quit", "Quit This One")
                    .kind(Kind::Primary)
                    .render(palette)
                    .on_click(|_, _, cx| cx.quit()),
            ),
            Trouble::Broken { path, .. } => {
                let path = path.clone(); // the button's own
                buttons
                    .child(
                        Button::new("trouble-show", "Show in Finder")
                            .kind(Kind::Primary)
                            .render(palette)
                            .on_click(move |_, _, cx| cx.reveal_path(&path)),
                    )
                    .child(
                        Button::new("trouble-again", "Try Again")
                            .render(palette)
                            .on_click(|_, _, cx| local::open_again(cx)),
                    )
                    .child(
                        Button::new("trouble-afresh", "Start Afresh\u{2026}")
                            .kind(Kind::Quiet)
                            .render(palette)
                            .debug_selector(|| "trouble-afresh".to_owned())
                            .on_click(cx.listener(|_, _, window, cx| ask_afresh(window, cx))),
                    )
            }
        };
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .p(px(S6))
            .child(
                div()
                    .debug_selector(|| "trouble".to_owned())
                    .max_w(px(WIDE))
                    .flex()
                    .flex_col()
                    .gap(px(S3))
                    .child(div().heading().child(trouble.title()))
                    .child(
                        div()
                            .body()
                            .text_color(rgb(palette.muted))
                            .child(trouble.words()),
                    )
                    .child(buttons),
            )
    }
}

fn ask_afresh(window: &mut Window, cx: &mut Context<Connections>) {
    let answer = window.prompt(
        PromptLevel::Warning,
        "Start afresh with an empty Sequelizer?",
        Some(
            "The file and the saved passwords beside it are renamed, not deleted, and stay in the same folder. Your databases aren\u{2019}t touched.",
        ),
        &["Start Afresh", "Cancel"],
        cx,
    );
    cx.spawn(async move |_, cx| {
        if answer.await != Ok(0) {
            return;
        }
        let moved = cx.background_spawn(async { local::set_aside() }).await;
        cx.update(|cx| match moved {
            Ok(()) => local::open_again(cx),
            Err(error) => stays(&error, cx),
        });
    })
    .detach();
}

/// It couldn't be moved: that is what the page says now.
fn stays(error: &std::io::Error, cx: &mut App) {
    if let Some(path) = local::default_path() {
        let why = format!("it couldn\u{2019}t be moved aside: {error}").into();
        cx.set_global(Trouble::Broken { why, path });
        cx.refresh_windows();
    }
}
