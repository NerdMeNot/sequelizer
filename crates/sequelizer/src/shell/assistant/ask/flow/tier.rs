//! The cheaper of two models answering first. Nothing it says of itself
//! tells when it is wrong (measured, 2027-01-02, over 339 answers of Claude
//! Haiku 5.5), but two tries at a question seldom go wrong alike: where
//! reads run without asking it is asked twice, side by side, and the rows
//! are held against each other. Where they differ, or a check of the app's
//! own fails, the stronger model takes the question over from the start.

use std::sync::Arc;
use std::time::Instant;

use gpui::{AppContext as _, AsyncApp, Context, Entity, SharedString, Task, WeakEntity};
use sequelizer_ai::Spend;
use sequelizer_context::ask;
use sequelizer_engine::Running;

use super::write::{Sent, Try, try_it};
use super::{SHOWN_ROWS, millis, read_for, write};
use crate::ai::{self, Key};
use crate::io::Io;
use crate::shell::assistant::ask::{Asking, First, Phase, Ran, Session, Step};
use crate::shell::assistant::thinking::usd;
use crate::shell::assistant::{
    Assistant, By, State, Tables, Turn, limit_reached, open_reader, quiet,
};

/// What the other try's step says it was.
const COMPARED: &str = "Answered it a second time, to compare";
/// A query slower than this isn't run a second time only to compare.
const TWICE_MS: u64 = 2_000;

/// The other try at the newest question, under way: an assistant out of
/// sight, so that nothing of it is drawn. It shares the AI's one session.
/// Dropped, it stops.
pub(in crate::shell::assistant) struct Beside {
    turn: u64,
    by: Entity<Assistant>,
    trying: Task<Try>,
}

/// Why the stronger model is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Why {
    /// The two tries came to other rows.
    Differ,
    /// One wrote a query, and the other asked back or answered in words.
    Unlike,
    /// What it wrote was refused time and again.
    Refused,
    GaveUp,
    /// Code doubts its rows.
    Rows,
    /// Held against the question, its query doesn't answer it.
    Wrong,
}

impl Why {
    const fn said(self) -> &'static str {
        match self {
            Self::Differ => "The two gave different numbers",
            Self::Unlike => "The two read your question differently",
            Self::Refused => "It took several tries at the query",
            Self::GaveUp => "It couldn\u{2019}t write a query that works",
            Self::Rows => "Its rows looked wrong",
            Self::Wrong => "Its query didn\u{2019}t answer your question",
        }
    }
}

impl Session {
    /// The two tries are compared by their rows, so only where reads run
    /// without asking.
    fn compares(&self) -> bool {
        self.higher.is_some() && self.rules.running() == Running::Reads
    }
}

/// Starts the other try at what was `sent`, where there is one.
pub(super) async fn start(
    this: &WeakEntity<Assistant>,
    session: &Session,
    sent: &Arc<Sent>,
    cx: &mut AsyncApp,
) {
    // Opened first, so that both use the one.
    let quiet = this.read_with(cx, |assistant, _| assistant.quiet.is_some());
    if !session.compares() || quiet.unwrap_or(true) || open_reader(this, cx).await.is_err() {
        return;
    }
    // Its own handles (mostly `Arc`s).
    let (session, sent) = (session.clone(), Arc::clone(sent));
    this.update(cx, |assistant, cx| {
        let by = cx.new(Assistant::new);
        by.update(cx, |by, _| by.stands_beside(assistant, session.turn));
        let turn = session.turn;
        let weak = by.downgrade();
        let trying = cx.spawn(async move |_, cx| try_it(&weak, &session, &sent, cx).await);
        assistant.beside = Some(Beside { turn, by, trying });
    })
    // The window closed meanwhile.
    .ok();
}

impl Assistant {
    /// Made to try `like`'s newest question, turn `turn`, out of sight.
    fn stands_beside(&mut self, like: &Self, turn: u64) {
        // Its own copies, mostly shared pointers: the other may change.
        self.quiet = Some(quiet::Quiet::default());
        self.place.clone_from(&like.place);
        self.catalog = Arc::clone(&like.catalog);
        self.whole = Arc::clone(&like.whole);
        self.tables = Tables::Read;
        self.rules.clone_from(&like.rules);
        self.reader.clone_from(&like.reader);
        self.turns.push(Turn {
            ask: Some(Asking::new()),
            ..Turn::new(turn, "")
        });
    }

    /// The other try let go of, and what it has cost so far.
    fn let_go(&mut self, cx: &mut Context<Self>) -> Spend {
        self.beside
            .take()
            .map_or_else(Spend::default, |beside| self.take_in(&beside.by, cx))
    }

    /// What another try was sent, kept with this one's; and what it cost.
    fn take_in(&mut self, by: &Entity<Self>, cx: &mut Context<Self>) -> Spend {
        let (spend, sent) = by.update(cx, |by, _| (by.cost(), std::mem::take(&mut by.exchanges)));
        self.exchanges.join(sent);
        spend
    }

    /// Ends the other try, as nothing is left to compare it with.
    pub(in crate::shell::assistant) fn end_beside(&mut self, cx: &mut Context<Self>) {
        let spend = self.let_go(cx);
        if let Some(turn) = self.turns.last_mut() {
            turn.spend = turn.spend.plus(spend);
        }
    }

    fn cost(&self) -> Spend {
        self.turns
            .last()
            .map_or_else(Spend::default, |turn| turn.spend)
    }
}

/// How the other try ended, once it has; its cost and what it was sent
/// join the turn.
async fn other(this: &WeakEntity<Assistant>, session: &Session, cx: &mut AsyncApp) -> Option<Try> {
    let waited = Instant::now();
    let Beside { by, trying, .. } = this
        .update(cx, |assistant, _| {
            let beside = assistant.beside.take();
            beside.filter(|beside| beside.turn == session.turn)
        })
        .ok()
        .flatten()?;
    let tried = trying.await;
    this.update(cx, |assistant, cx| {
        let spend = assistant.take_in(&by, cx);
        if let Some(turn) = assistant.turns.last_mut() {
            turn.spend = turn.spend.plus(spend);
            if let Some(asking) = turn.ask.as_mut() {
                let step = Step::done(COMPARED, millis(waited));
                asking.trail.push(Step { spend, ..step });
            }
        }
    })
    .ok()?;
    Some(tried)
}

/// Whether the other try speaks against one that `tried` came of, which
/// has no rows to compare.
pub(super) async fn unlike(
    this: &WeakEntity<Assistant>,
    session: &Session,
    tried: &Try,
    cx: &mut AsyncApp,
) -> Option<Why> {
    match tried {
        Try::GaveUp => return Some(Why::GaveUp),
        Try::Refused => return Some(Why::Refused),
        // The rows tell; and where the provider failed, nothing does.
        Try::Query(_) | Try::Stopped => return None,
        Try::Asks | Try::Words | Try::Elsewhere | Try::Nothing => {}
    }
    let theirs = other(this, session, cx).await?;
    let like = std::mem::discriminant(tried) == std::mem::discriminant(&theirs);
    (!like && !matches!(theirs, Try::Stopped)).then_some(Why::Unlike)
}

/// Whether the other try's rows speak against `ran`, or code does, unless
/// it is `settled` why they are as they are.
pub(super) async fn doubts(
    this: &WeakEntity<Assistant>,
    session: &Session,
    (ran, settled): (&Ran, bool),
    cx: &mut AsyncApp,
) -> Option<Why> {
    session.higher.as_ref()?;
    let differ = match other(this, session, cx).await {
        None | Some(Try::Stopped) => None,
        Some(Try::Query(sql)) => {
            let same = same_answer(this, session, (ran, &sql), cx).await;
            (!same).then_some(Why::Differ)
        }
        Some(_) => Some(Why::Unlike),
    };
    differ.or_else(|| {
        let wrong = ask::doubts(&ran.listed.columns, &ran.listed.rows, &ran.shape);
        (!wrong.is_empty() && !ran.more && !settled).then_some(Why::Rows)
    })
}

/// Whether `sql` comes to the rows of `ran`. Taken as the same where that
/// can't be told: rows cut short, or a query too slow to run twice.
async fn same_answer(
    this: &WeakEntity<Assistant>,
    session: &Session,
    (ran, sql): (&Ran, &str),
    cx: &mut AsyncApp,
) -> bool {
    let same = this
        .read_with(cx, |assistant, _| {
            let mine = assistant.turns.last()?.ask.as_ref()?.sql.as_deref()?;
            Some(ask::same_query(mine, sql))
        })
        .ok()
        .flatten()
        .unwrap_or(false);
    if same || ran.more || ran.ms > TWICE_MS {
        return true;
    }
    let asked = (sql, SHOWN_ROWS, "to compare two tries at the question");
    match read_for(this, session, asked, cx).await {
        Ok(rows) => !rows.more && ask::same_rows(&ran.listed.rows, &rows.rows),
        Err(_) => false,
    }
}

/// The question from the start, by the stronger model, as `why` says the
/// cheaper wasn't sure. `None` where it can't be asked: the answer there
/// is stands, and says so.
pub(super) async fn hand_on(
    this: &WeakEntity<Assistant>,
    session: &Session,
    why: Why,
    cx: &mut AsyncApp,
) -> Option<State> {
    let Some(stronger) = raise(this, session, why, cx).await else {
        unsure(this, session, why, cx);
        return None;
    };
    // Its query runs as the turn ends, as any does.
    Some(write::go_on(this, &stronger, cx).await)
}

/// The turn begun again for the stronger model, and what to ask it with.
pub(super) async fn raise(
    this: &WeakEntity<Assistant>,
    session: &Session,
    why: Why,
    cx: &mut AsyncApp,
) -> Option<Session> {
    let higher = session.higher.as_deref()?;
    let names = ai::Names::of(&session.model, higher);
    let gateway = if limit_reached(this, session.rules.budget, cx).is_some() {
        None
    } else {
        let connecting = cx.update(|cx| {
            let (key, address) = (session.rules.key, session.rules.address.clone());
            ai::connect(cx.global::<Io>(), higher, Key::from_kept(key), address)
        });
        connecting.await.ok()
    };
    let gateway = gateway?;
    // The next steps' own, over the same shared parts.
    let stronger = Session {
        gateway,
        model: higher.into(),
        higher: None,
        ..session.clone()
    };
    this.update(cx, |assistant, cx| {
        let beside = assistant.beside.is_some();
        let more = assistant.let_go(cx);
        let turn = assistant.turns.last_mut()?;
        turn.spend = turn.spend.plus(more);
        turn.model.clone_from(&stronger.model);
        turn.by = By::Stronger;
        let asking = turn.ask.as_mut()?;
        asking.hand_on((why.said(), beside), names, more);
        assistant.by = By::Stronger;
        assistant.session = Some(stronger.clone());
        cx.notify();
        Some(())
    })
    .ok()
    .flatten()?;
    Some(stronger)
}

/// Said where the stronger model couldn't be asked: the answer is the
/// cheaper one's all the same.
pub(super) fn unsure(this: &WeakEntity<Assistant>, session: &Session, why: Why, cx: &mut AsyncApp) {
    let Some(higher) = session.higher.as_deref() else {
        return;
    };
    let names = ai::Names::of(&session.model, higher);
    this.update(cx, |assistant, cx| {
        if let Some(asking) = assistant.asking_mut() {
            let said = format!(
                "{}, and {} couldn\u{2019}t be asked",
                why.said(),
                names.then
            );
            asking.note.get_or_insert_with(|| {
                format!("{} wasn\u{2019}t sure of this. {said}.", names.first).into()
            });
            asking.trail.push(Step::done(said, 0));
        }
        cx.notify();
    })
    .ok();
}

impl Asking {
    /// While the stronger model works out the query: that it does, and why.
    pub(in crate::shell::assistant) fn handed(&self) -> Option<SharedString> {
        let names = &self.first.as_ref()?.names;
        matches!(
            self.phase,
            Phase::Reading | Phase::Writing | Phase::Checking
        )
        .then(|| {
            format!(
                "{} wasn\u{2019}t sure. Asking {}\u{2026}",
                names.first, names.then
            )
            .into()
        })
    }

    /// What each of the two cost: "Haiku $0.0041, Sonnet $0.018".
    pub(in crate::shell::assistant) fn by_each(&self) -> Option<String> {
        let First { names, spend } = self.first.as_ref()?;
        let (first, all) = (spend.cost_usd?, self.spend().cost_usd?);
        Some(format!(
            "{} {}, {} {}",
            names.first,
            usd(first),
            names.then,
            usd(all - first)
        ))
    }

    /// Begun again for the stronger of two models: what the cheaper did is
    /// one step, with what it cost and `more`, then why it wasn't enough.
    fn hand_on(&mut self, (why, beside): (&str, bool), names: ai::Names, more: Spend) {
        let twice = beside || self.trail.iter().any(|step| *step.what == *COMPARED);
        let spend = self.spend().plus(more);
        let did = if twice {
            "answered twice, side by side"
        } else {
            "answered first"
        };
        let cheaper = Step {
            spend,
            ..Step::done(format!("{} {did}", names.first), self.worked_ms())
        };
        let handed = Step {
            handed: true,
            ..Step::done(format!("{why}, so {} took over", names.then), 0)
        };
        let settled = std::mem::take(&mut self.settled);
        let without = std::mem::take(&mut self.without);
        // How it was read is the cheaper one's, but for what was settled.
        let reading = if settled.is_empty() && without.is_empty() {
            ask::Reading::default()
        } else {
            std::mem::take(&mut self.reading)
        };
        *self = Self {
            reading,
            settled,
            without,
            trail: vec![cheaper, handed],
            trail_open: self.trail_open,
            first: Some(First { names, spend }),
            ..Self::new()
        };
    }
}
