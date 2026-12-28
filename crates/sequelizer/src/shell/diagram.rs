//! A schema as a diagram: a card a table with its keys, a line a key, each
//! table left of those it points to. Dragged about, zoomed, searched; a
//! card pressed keeps only what it is joined to in ink. Drawn from the
//! window's one Meaning: nothing is asked of the database.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    App, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding,
    MouseMoveEvent, Pixels, Point, ScrollHandle, SharedString, Size, Subscription, Task, Window,
    actions, point, prelude::*, px, size,
};
use sequelizer_context::Name;
use sequelizer_engine::ObjectKind;
use sequelizer_engine::diagram::{Diagram, Inks, Lists, Spot};

use super::export_rows::write_whole;
use super::meaning::{Meaning, MeaningEvent};
use super::table::{downloads, shown};
use super::{ObjectTab, Shell, Shown};
use crate::assets::Icon;
use crate::field::{FieldEvent, TextField};
use crate::local::Local;
use crate::theme::Appearance;
use crate::theme::size::{LIST, RAIL, S6, STATUS, TABS, TITLE_BAR};

mod draw;
mod made;

const CONTEXT: &str = "Diagram";
/// How wide the tables are set, whatever the window's width: what a person
/// moved stays where they put it.
const ROOM: f32 = 1_600.;
/// How near and how far it is seen, and a press of + or −.
const NEAREST: f32 = 1.5;
const FURTHEST: f32 = 0.15;
const STEP: f32 = 1.25;
/// Seen whole, it is never nearer than its own size.
const WHOLE: f32 = 1.;
/// A press that moves less than this is a press.
const HELD_STILL: f32 = 3.;
/// Room around the cards.
const AROUND: f32 = S6;
/// Kept once a card is let go of for this long.
const SETTLED: Duration = Duration::from_millis(400);

actions!(diagram, [LetGo, Find, Nearer, Further, Whole]);

pub fn bind_keys(cx: &mut App) {
    let c = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("escape", LetGo, c),
        KeyBinding::new("cmd-f", Find, c),
        KeyBinding::new("cmd-=", Nearer, c),
        KeyBinding::new("cmd-+", Nearer, c),
        KeyBinding::new("cmd--", Further, c),
        KeyBinding::new("cmd-0", Whole, c),
    ]);
}

/// What the diagram asks the window to do.
pub(super) enum DiagramEvent {
    /// Open a table.
    Open(Name),
}

/// What the pointer holds: the ground under the cards, or a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    Ground,
    Card(usize),
}

#[derive(Debug, Clone, Copy)]
struct Grab {
    what: Held,
    from: Point<Pixels>,
    /// Where it was: the ground's scroll, or the card's place.
    was: Point<f32>,
    moved: bool,
}

/// The cards a person moved, by what they list and the table's name.
type Moved = BTreeMap<(Lists, Box<str>), Spot>;

pub(super) struct DiagramView {
    focus: FocusHandle,
    schema: Box<str>,
    meaning: Option<(Entity<Meaning>, [Subscription; 2])>,
    drawn: Diagram,
    lists: Lists,
    /// Where each card stands: worked out from `drawn`, `lists` and
    /// `moved` whenever one of them changes.
    spots: Vec<Spot>,
    /// Read from the store once it is known which database this is.
    moved: Option<Moved>,
    /// `None` shows it whole, however large the window is.
    zoom: Option<f32>,
    scroll: ScrollHandle,
    /// What is picked is to be brought to the middle as it is drawn next,
    /// when it is known how large the middle is.
    centring: bool,
    picked: Option<usize>,
    over: Option<usize>,
    grab: Option<Grab>,
    find: Entity<TextField>,
    _typed: Subscription,
    /// The table to show once it is read.
    first: Option<Box<str>>,
    menu: bool,
    /// What came of taking it out of the app.
    said: Option<SharedString>,
    keeping: Option<Task<()>>,
    /// Development only: what to do once it is drawn.
    dev: Vec<String>,
}

impl EventEmitter<DiagramEvent> for DiagramView {}

impl Focusable for DiagramView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

impl DiagramView {
    fn new(schema: &str, first: Option<&str>, cx: &mut Context<Self>) -> Self {
        let find = cx.new(|cx| {
            TextField::new("", cx)
                .with_icon(Icon::Search)
                .with_placeholder("Find a table")
        });
        let typed = cx.subscribe(&find, |view, _, event: &FieldEvent, cx| match event {
            FieldEvent::Changed => view.look(false, cx),
            FieldEvent::Submit => view.look(true, cx),
        });
        Self {
            focus: cx.focus_handle(),
            schema: schema.into(),
            meaning: None,
            drawn: Diagram::default(),
            lists: Lists::default(),
            spots: Vec::new(),
            moved: None,
            zoom: None,
            scroll: ScrollHandle::new(),
            centring: false,
            picked: None,
            over: None,
            grab: None,
            find,
            _typed: typed,
            first: first.map(Into::into),
            menu: false,
            said: None,
            keeping: None,
            dev: crate::switches::var("SEQUELIZER_DEV_DIAGRAM").map_or_else(
                |_| Vec::new(),
                |steps| steps.split(';').skip(1).map(str::to_owned).collect(),
            ),
        }
    }

    pub(super) fn set_meaning(&mut self, meaning: Entity<Meaning>, cx: &mut Context<Self>) {
        let had = self.meaning.as_ref();
        if had.is_some_and(|(had, _)| *had == meaning) {
            return;
        }
        let seen = cx.observe(&meaning, |_, _, cx| cx.notify());
        let read = cx.subscribe(&meaning, |view, _, event, cx| {
            if let MeaningEvent::Read = event {
                view.read(cx);
            }
        });
        let key = meaning.read(cx).kept_as("diagram", &self.schema);
        let asked = cx
            .global::<Local>()
            .ask(move |store| store.setting(&key).ok().flatten());
        cx.spawn(async move |view, cx| {
            // Not read, everything stands where it is put.
            let kept = asked.await.flatten();
            view.update(cx, |view, cx| {
                view.moved = Some(kept.as_deref().map_or_else(Moved::new, read_moved));
                view.arrange(cx);
            })
            // The tab closed meanwhile.
            .ok();
        })
        .detach();
        self.meaning = Some((meaning, [seen, read]));
        self.read(cx);
    }

    /// Whether there is something to draw yet.
    pub(super) const fn is_read(&self) -> bool {
        self.moved.is_some()
    }

    /// Makes it again out of the tables as they were read last.
    fn read(&mut self, cx: &mut Context<Self>) {
        let Some((meaning, _)) = &self.meaning else {
            return;
        };
        // What is picked stays so, wherever it is among them now.
        let picked = self.picked.and_then(|at| self.drawn.entities.get(at));
        let picked = picked.map(|entity| entity.called.clone());
        self.drawn = made::of(meaning.read(cx), &self.schema);
        self.picked = picked.and_then(|name| self.at(&name));
        self.over = None;
        self.grab = None;
        self.arrange(cx);
    }

    /// The card of the table called `name`.
    fn at(&self, name: &str) -> Option<usize> {
        let entities = &self.drawn.entities;
        entities.iter().position(|entity| *entity.called == *name)
    }

    /// Puts every card in its place: its own, or where a person left it.
    fn arrange(&mut self, cx: &mut Context<Self>) {
        self.spots = self.drawn.place(self.lists, ROOM).spots;
        if let Some(moved) = &self.moved {
            for (entity, spot) in self.drawn.entities.iter().zip(&mut self.spots) {
                // The key's own copy of the name, to look it up by.
                if let Some(kept) = moved.get(&(self.lists, entity.called.clone())) {
                    *spot = *kept;
                }
            }
        }
        if !self.drawn.entities.is_empty()
            && self.is_read()
            && let Some(first) = self.first.take()
        {
            self.show(self.at(&first), cx);
        }
        if self.is_read() && !self.drawn.entities.is_empty() {
            self.dev_steps(cx);
        }
        cx.notify();
    }

    /// `SEQUELIZER_DEV_DIAGRAM=<schema>;<step>;…`, for screenshots:
    /// `all`, `pick:<table>`, `find:<words>`, `menu`, `nearer`, `whole`,
    /// `svg:<file>` (writes it without the save panel).
    fn dev_steps(&mut self, cx: &mut Context<Self>) {
        for step in std::mem::take(&mut self.dev) {
            match step.split_once(':').unwrap_or((&step, "")) {
                ("all", _) => self.list(Lists::All, cx),
                ("pick", name) => self.show(self.at(name), cx),
                ("find", words) => self.find.update(cx, |find, cx| find.set_text(words, cx)),
                ("menu", _) => self.menu = true,
                ("svg", path) => self.write_svg(path.into(), cx),
                ("nearer", _) => self.zoom_by(STEP, None, cx),
                _ => self.whole(cx),
            }
        }
    }

    fn list(&mut self, lists: Lists, cx: &mut Context<Self>) {
        self.lists = lists;
        self.arrange(cx);
        self.centring = true;
    }

    /// Whether a person moved any of its cards.
    fn is_moved(&self) -> bool {
        let moved = self.moved.as_ref();
        moved.is_some_and(|moved| moved.keys().any(|(lists, _)| *lists == self.lists))
    }

    /// Puts the cards a person moved back.
    fn put_back(&mut self, cx: &mut Context<Self>) {
        if let Some(moved) = &mut self.moved {
            let now = self.lists;
            moved.retain(|(lists, _), _| *lists != now);
        }
        self.keep(cx);
        self.arrange(cx);
    }

    /// Keeps where the cards were moved to, once they are left alone.
    fn keep(&mut self, cx: &Context<Self>) {
        let (Some((meaning, _)), Some(moved)) = (&self.meaning, &self.moved) else {
            return;
        };
        let key = meaning.read(cx).kept_as("diagram", &self.schema);
        let text = write_moved(moved);
        self.keeping = Some(cx.spawn(async move |_, cx| {
            cx.background_executor().timer(SETTLED).await;
            cx.update(|cx| {
                cx.global::<Local>().send(move |store| {
                    // Not kept, they hold as long as the tab.
                    let done = store.set_setting(&key, &text);
                    store.noted(done);
                });
            });
        }));
    }

    // ---- Where it is seen from ----

    /// The room it is drawn in: near enough until it was drawn once.
    fn seen(&self, window: &Window) -> Size<Pixels> {
        let seen = self.scroll.bounds().size;
        if seen.width > px(0.) {
            return seen;
        }
        let all = window.viewport_size();
        let over = TITLE_BAR + TABS + STATUS + draw::HEAD;
        size(all.width - px(RAIL + LIST), all.height - px(over))
    }

    /// How near it is seen: as it was set, or so that it is all in view.
    fn zoom_in(&self, seen: Size<Pixels>) -> f32 {
        self.zoom.unwrap_or_else(|| {
            let (right, low) = self.drawn.extent(&self.spots, self.lists);
            let fits = |seen: Pixels, all: f32| (f32::from(seen) - 2. * AROUND) / all.max(1.);
            let fit = fits(seen.width, right).min(fits(seen.height, low));
            fit.clamp(FURTHEST, WHOLE)
        })
    }

    /// Where the drawing starts: in the middle while it is the smaller.
    fn start(&self, seen: Size<Pixels>, zoom: f32) -> Point<f32> {
        let (right, low) = self.drawn.extent(&self.spots, self.lists);
        let room = |seen: Pixels, all: f32| ((f32::from(seen) - all * zoom) / 2.).max(AROUND);
        point(room(seen.width, right), room(seen.height, low))
    }

    /// Scrolls there, never past an end: what is in view is worked out
    /// from it before it is laid out.
    fn scroll_to(&self, to: Point<Pixels>, seen: Size<Pixels>) {
        let zoom = self.zoom_in(seen);
        let (right, low) = self.drawn.extent(&self.spots, self.lists);
        let end = |to: Pixels, seen: Pixels, all: f32| {
            let furthest = (seen - px(all * zoom + 2. * AROUND)).min(px(0.));
            to.clamp(furthest, px(0.))
        };
        self.scroll.set_offset(point(
            end(to.x, seen.width, right),
            end(to.y, seen.height, low),
        ));
    }

    /// Nearer or further, what is under `about` staying there; the middle
    /// where nothing is pointed at.
    fn zoom_by(&mut self, times: f32, about: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let bounds = self.scroll.bounds();
        let was = self.zoom_in(bounds.size);
        let zoom = (was * times).clamp(FURTHEST, NEAREST);
        let about = about.unwrap_or_else(|| bounds.center()) - bounds.origin;
        let about = point(f32::from(about.x), f32::from(about.y));
        let offset = self.scroll.offset();
        let (before, after) = (self.start(bounds.size, was), self.start(bounds.size, zoom));
        let to = |about: f32, offset: Pixels, before: f32, after: f32| {
            let under = (about - f32::from(offset) - before) / was;
            px(about - after - under * zoom)
        };
        let to = point(
            to(about.x, offset.x, before.x, after.x),
            to(about.y, offset.y, before.y, after.y),
        );
        self.zoom = Some(zoom);
        self.scroll_to(to, bounds.size);
        cx.notify();
    }

    /// Shows all of it.
    fn whole(&mut self, cx: &mut Context<Self>) {
        self.zoom = None;
        self.scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
    }

    /// Brings what is picked to the middle, else starts from the top.
    fn centre(&mut self, window: &Window) {
        let seen = self.seen(window);
        let card = self
            .picked
            .and_then(|at| self.drawn.card(at, &self.spots, self.lists));
        let Some(card) = card else {
            self.scroll.set_offset(point(px(0.), px(0.)));
            return;
        };
        // Near enough to read it.
        if self.zoom_in(seen) < draw::READ {
            self.zoom = Some(WHOLE);
        }
        let zoom = self.zoom_in(seen);
        let start = self.start(seen, zoom);
        let to = |seen: Pixels, start: f32, middle: f32| {
            px(f32::from(seen) / 2. - start - middle * zoom)
        };
        let to = point(
            to(seen.width, start.x, card.at.x + card.width / 2.),
            to(seen.height, start.y, card.at.y + card.height / 2.),
        );
        self.scroll_to(to, seen);
    }

    // ---- Picking and finding ----

    fn show(&mut self, at: Option<usize>, cx: &mut Context<Self>) {
        self.picked = at;
        self.centring = at.is_some();
        cx.notify();
    }

    /// The tables whose name has what is typed.
    fn found(&self, cx: &App) -> Vec<usize> {
        let words = self.find.read(cx).text().trim().to_lowercase();
        if words.is_empty() {
            return Vec::new();
        }
        let entities = self.drawn.entities.iter().enumerate();
        let mut found: Vec<_> = entities
            .filter(|(_, entity)| entity.called.to_lowercase().contains(&words))
            .collect();
        // The one that starts so is likelier meant.
        found.sort_by_key(|(_, entity)| !entity.name.to_lowercase().starts_with(&words));
        found.into_iter().map(|(at, _)| at).collect()
    }

    /// Goes to the first found, or to the `next` after the one shown.
    fn look(&mut self, next: bool, cx: &mut Context<Self>) {
        let found = self.found(cx);
        let now = found.iter().position(|at| Some(*at) == self.picked);
        let to = match now {
            Some(now) if next => found.get(now + 1).or_else(|| found.first()),
            Some(now) => found.get(now),
            None => found.first(),
        };
        self.show(to.copied(), cx);
    }

    fn let_go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu {
            self.menu = false;
        } else {
            self.picked = None;
            self.find.update(cx, |find, cx| find.set_text("", cx));
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn open(&self, at: usize, cx: &mut Context<Self>) {
        if let Some(entity) = self.drawn.entities.get(at) {
            let name = Name::new(&entity.schema, &entity.name);
            cx.emit(DiagramEvent::Open(name));
        }
    }

    // ---- Holding a card, or the ground ----

    fn take(&mut self, what: Held, from: Point<Pixels>, cx: &mut Context<Self>) {
        let was = match what {
            Held::Ground => {
                let offset = self.scroll.offset();
                point(f32::from(offset.x), f32::from(offset.y))
            }
            Held::Card(at) => match self.spots.get(at) {
                Some(spot) => point(spot.x, spot.y),
                None => return,
            },
        };
        self.grab = Some(Grab {
            what,
            from,
            was,
            moved: false,
        });
        cx.notify();
    }

    fn drag(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let seen = self.scroll.bounds().size;
        let Some(grab) = &mut self.grab else {
            return;
        };
        let by = event.position - grab.from;
        let by = point(f32::from(by.x), f32::from(by.y));
        if !grab.moved && by.x.abs().max(by.y.abs()) < HELD_STILL {
            return;
        }
        grab.moved = true;
        let grab = *grab;
        match grab.what {
            Held::Ground => {
                let to = point(px(grab.was.x + by.x), px(grab.was.y + by.y));
                self.scroll_to(to, seen);
            }
            Held::Card(at) => {
                // Set now, so the drawing doesn't shrink or grow under
                // the hand as the card goes further out.
                let zoom = self.zoom_in(seen);
                self.zoom = Some(zoom);
                if let Some(spot) = self.spots.get_mut(at) {
                    *spot = Spot {
                        x: (grab.was.x + by.x / zoom).max(0.),
                        y: (grab.was.y + by.y / zoom).max(0.),
                    };
                }
            }
        }
        cx.notify();
    }

    /// The button let go: what was held is put down, or was only pressed.
    fn put_down(&mut self, clicks: usize, cx: &mut Context<Self>) {
        let Some(grab) = self.grab.take() else {
            return;
        };
        match grab.what {
            Held::Card(at) if grab.moved => {
                let name = self.drawn.entities.get(at).map(|e| e.called.clone());
                if let (Some(name), Some(spot), Some(moved)) =
                    (name, self.spots.get(at), &mut self.moved)
                {
                    moved.insert((self.lists, name), *spot);
                }
                self.keep(cx);
            }
            Held::Card(at) if clicks > 1 => self.open(at, cx),
            Held::Card(at) => self.picked = Some(at),
            Held::Ground if !grab.moved => self.picked = None,
            Held::Ground => {}
        }
        cx.notify();
    }

    // ---- Taking it out of the app ----

    fn copy_mermaid(&mut self, cx: &mut Context<Self>) {
        let text = self.drawn.mermaid(self.lists);
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.menu = false;
        self.said = Some("Copied as Mermaid".into());
        cx.notify();
    }

    fn save_svg(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.menu = false;
        cx.notify();
        let name = format!("{}.svg", self.schema.replace(['/', ':'], "-"));
        let asked = cx.prompt_for_new_path(&downloads(), Some(&name));
        cx.spawn_in(window, async move |view, cx| {
            let path = match asked.await {
                Ok(Ok(Some(path))) => path,
                // Cancelled.
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(error)) => {
                    let said = format!("The save panel failed: {error}");
                    view.update(cx, |view, cx| view.say(said, cx)).ok();
                    return;
                }
            };
            // The tab closed meanwhile.
            view.update(cx, |view, cx| view.write_svg(path, cx)).ok();
        })
        .detach();
    }

    fn write_svg(&self, path: PathBuf, cx: &Context<Self>) {
        // On paper: light, whatever the app is in.
        let light = Appearance::Light.palette();
        let inks = Inks {
            paper: light.page,
            card: light.work,
            edge: light.strong,
            ink: light.work_text,
            muted: light.muted,
            line: light.quiet_ink,
        };
        let svg = self.drawn.svg(&self.spots, self.lists, &inks);
        let writing = cx.background_spawn(async move {
            match write_whole(&path, svg.as_bytes()) {
                Ok(()) => format!("Saved to {}", shown(&path)),
                Err(error) => format!("Couldn\u{2019}t save it: {error}"),
            }
        });
        cx.spawn(async move |view, cx| {
            let said = writing.await;
            // The tab closed meanwhile: the file is there.
            view.update(cx, |view, cx| view.say(said, cx)).ok();
        })
        .detach();
    }

    fn say(&mut self, said: String, cx: &mut Context<Self>) {
        self.said = Some(said.into());
        cx.notify();
    }
}

#[cfg(test)]
#[cfg(feature = "server-tests")]
impl DiagramView {
    pub(super) const fn finder(&self) -> &Entity<TextField> {
        &self.find
    }

    /// The table picked; nothing where none is.
    pub(super) fn picked_name(&self) -> String {
        let picked = self.picked.and_then(|at| self.drawn.entities.get(at));
        picked.map_or_else(String::new, |entity| entity.called.to_string())
    }
}

/// One card moved, a line: what it lists, its place, its name last, which
/// may have anything in it but a line's end.
fn write_moved(moved: &Moved) -> String {
    let named = moved.iter().filter(|((_, name), _)| !name.contains('\n'));
    named.fold(String::new(), |mut text, ((lists, name), spot)| {
        let lists = match lists {
            Lists::Keys => "keys",
            Lists::All => "all",
        };
        // Writing to a String never fails.
        writeln!(text, "{lists} {:.0} {:.0} {name}", spot.x, spot.y).ok();
        text
    })
}

fn read_moved(text: &str) -> Moved {
    let line = |line: &str| {
        let mut parts = line.splitn(4, ' ');
        let lists = match parts.next()? {
            "keys" => Lists::Keys,
            "all" => Lists::All,
            _ => return None,
        };
        let mut place = || parts.next()?.parse().ok().filter(|p: &f32| p.is_finite());
        let (x, y): (f32, f32) = (place()?, place()?);
        let spot = Spot {
            x: x.max(0.),
            y: y.max(0.),
        };
        Some(((lists, parts.next()?.into()), spot))
    };
    text.lines().filter_map(line).collect()
}

impl Shell {
    /// The diagram of `schema`: its tab, or a new one, on `table` where
    /// one was asked about.
    pub(super) fn open_diagram(
        &mut self,
        schema: &str,
        table: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let open = self.tabs.iter().enumerate().find_map(|(index, tab)| {
            let object = tab.object.as_ref()?;
            match &object.view {
                // An entity handle is a cheap reference.
                Shown::Diagram(view) if *view.read(cx).schema == *schema => {
                    Some((index, Entity::clone(view)))
                }
                _ => None,
            }
        });
        if let Some((index, view)) = open {
            self.show_tab(index, window, cx);
            if let Some(table) = table {
                view.update(cx, |view, cx| view.show(view.at(table), cx));
            }
            return;
        }
        let view = cx.new(|cx| DiagramView::new(schema, table, cx));
        let events = cx.subscribe_in(&view, window, |shell, _, event, window, cx| match event {
            DiagramEvent::Open(name) => {
                shell.open_object(
                    &name.schema,
                    &name.table,
                    ObjectKind::Table,
                    true,
                    true,
                    window,
                    cx,
                );
            }
        });
        self.new_tab("", window, cx);
        let title = self.diagram_title(schema);
        let Some(tab) = self.tabs.last_mut() else {
            return;
        };
        let object = ObjectTab {
            view: Shown::Diagram(view),
            _events: events,
        };
        object.focus(window, cx);
        tab.object = Some(object);
        tab.title = Some(title.into());
        self.place_meaning(cx);
        cx.notify();
    }

    /// "sales diagram"; where the schema only stands for the database, its
    /// name.
    fn diagram_title(&self, schema: &str) -> String {
        let dialect = self.can().dialect;
        if dialect.called(schema, "").is_empty() {
            "Diagram".to_owned()
        } else {
            format!("{schema} diagram")
        }
    }

    /// The diagram of the schema the explorer shows.
    pub(super) fn show_diagram(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let home = self.can().dialect.home_schema();
        let shown = self.explorer.read(cx).schema_shown();
        let schema = shown.map_or_else(|| home.to_owned(), str::to_owned);
        self.open_diagram(&schema, None, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_moved_is_read_as_it_was_kept() {
        let moved = Moved::from([
            ((Lists::Keys, "orders".into()), Spot { x: 12., y: 40. }),
            ((Lists::All, "a b.c d".into()), Spot { x: 0., y: 7. }),
        ]);
        assert_eq!(read_moved(&write_moved(&moved)), moved);
        assert_eq!(
            read_moved("keys NaN 2 a\nkeys 1 b\nother 1 2 c\n\nkeys -4 2 d"),
            Moved::from([((Lists::Keys, "d".into()), Spot { x: 0., y: 2. })])
        );
    }
}
