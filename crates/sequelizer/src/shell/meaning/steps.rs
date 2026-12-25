//! History's jobs on the store's thread: the steps what is known was
//! made in, one taken back, and all of it as it was on a day. Each is
//! itself kept as a step, so nothing is ever lost.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, SystemTime};

use sequelizer_context::Name;
use sequelizer_context::atlas::{Ledger, Mark, Source};
use sequelizer_context::facts::Ask;
use sequelizer_context::fits;
use sequelizer_context::history::{self, Known, Part, Step, Version, between};
use sequelizer_store::{Error, KNOWLEDGE_VERSIONS, Knowledge, Scope, Store, Write};

use super::waiting;

/// The most versions read for History, over every table.
const VERSIONS: u32 = 2_000;

/// What starts the words of a step that takes another back, and of one
/// that takes that back.
const UNDID: &str = "You undid: ";
const REDID: &str = "You put back: ";
const WENT: &str = "You went back to ";
pub(super) const ANSWERED: &str = "You answered: ";
pub(super) const SAID: &str = "You said: ";
pub(super) const EDITED: &str = "You edited ";
pub(super) const REMOVED: &str = "You removed ";

/// Every step kept, newest first, and this Mac's offset from UTC in
/// seconds.
pub(super) struct Steps {
    pub steps: Vec<Step>,
    pub offset: i64,
}

pub(super) fn read(store: &Store, scope: Scope<'_>) -> Result<Steps, Error> {
    let kept = store.knowledge_history(scope, VERSIONS)?;
    let mut fetched: BTreeMap<Option<&Name>, u32> = BTreeMap::new();
    for (about, _) in &kept {
        *fetched.entry(about.as_ref()).or_default() += 1;
    }
    let mut cut = BTreeSet::new();
    let all = u32::try_from(kept.len()).is_ok_and(|n| n < VERSIONS);
    for (about, n) in fetched {
        if n >= KNOWLEDGE_VERSIONS || (!all && store.knowledge_version_count(scope, about)? > n) {
            // The set owns its names.
            cut.insert(about.cloned());
        }
    }
    let versions: Vec<Version<'_>> = kept
        .iter()
        .map(|(about, version)| Version {
            id: version.id,
            about: about.as_ref(),
            text: &version.text,
            by_ai: version.by_ai,
            what: &version.what,
            at: version.at,
        })
        .collect();
    Ok(Steps {
        steps: history::steps(&versions, &cut),
        offset: store.local_offset()?,
    })
}

/// What taking a step back came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Undone {
    pub lines: usize,
    /// Lines changed again since, left as they are.
    pub left: usize,
}

/// Takes `step` back, but for the lines changed again since.
pub(super) fn undo(store: &mut Store, scope: Scope<'_>, step: &Step) -> Result<Undone, Error> {
    let what = match step.what.strip_prefix(UNDID) {
        Some(undone) => format!("{REDID}{undone}"),
        None => format!(
            "{UNDID}{}",
            step.what.strip_prefix(REDID).unwrap_or(&step.what)
        ),
    };
    let mut lines = 0;
    for part in &step.parts {
        let versions = store.knowledge_versions(scope, part.about.as_ref())?;
        let Some(after) = part_undone(part, &versions) else {
            continue;
        };
        lines += put(store, scope, part.about.as_ref(), &versions, &after, &what)?;
    }
    // An answer taken back leaves its question to be asked again; put
    // back, the question is answered.
    if let (Some(ask), Some(table)) = (
        asked(&step.what),
        step.parts.first().and_then(|part| part.about.as_ref()),
    ) {
        let key = format!("{}{ask}", Ask::KEY);
        if step.what.starts_with(UNDID) {
            let mark = Mark::new(Source::Told, SystemTime::now()).by("you");
            store.mark_facts(scope, table, &[(key, mark)])?;
        } else {
            store.forget_marks(scope, table, &[key])?;
        }
    }
    Ok(Undone {
        lines,
        left: step.lines().saturating_sub(lines),
    })
}

/// The question a step answered, undid the answer to, or put back.
fn asked(what: &str) -> Option<&str> {
    [UNDID, REDID]
        .iter()
        .find_map(|start| what.strip_prefix(start))
        .unwrap_or(what)
        .strip_prefix(ANSWERED)
}

fn part_undone(part: &Part, versions: &[Knowledge]) -> Option<Known> {
    let about = part.about.as_ref();
    let read = |id: i64| {
        let version = versions.iter().find(|v| v.id == id)?;
        Some(Known::read(about, &version.text))
    };
    let now = Known::read(about, &versions.first()?.text);
    let was = match part.was {
        // Let go of since: what it said isn't known, so nothing is
        // guessed.
        Some(id) => read(id)?,
        None => Known::read(about, ""),
    };
    Some(now.undone(&was, &read(part.then)?))
}

/// Puts every text back as it was at `end`, called `day`. A text whose
/// versions don't reach that far is left as it is.
pub(super) fn go_back(
    store: &mut Store,
    scope: Scope<'_>,
    end: SystemTime,
    day: &str,
) -> Result<Undone, Error> {
    let what = format!("{WENT}{day}");
    let texts: BTreeSet<Option<Name>> = store
        .knowledge_history(scope, VERSIONS)?
        .into_iter()
        .map(|(about, _)| about)
        .collect();
    let mut undone = Undone { lines: 0, left: 0 };
    for about in &texts {
        let about = about.as_ref();
        let versions = store.knowledge_versions(scope, about)?;
        let full = u32::try_from(versions.len()).is_ok_and(|n| n >= KNOWLEDGE_VERSIONS);
        let after = match versions.iter().find(|v| v.at < end) {
            Some(version) => Known::read(about, &version.text),
            None if full => {
                undone.left += 1;
                continue;
            }
            None => Known::read(about, ""),
        };
        undone.lines += put(store, scope, about, &versions, &after, &what)?;
    }
    // Questions answered after that day are asked again.
    let ledger = store.ledger(scope)?;
    let mut later: BTreeMap<&Name, Vec<String>> = BTreeMap::new();
    for (table, key, mark) in ledger.marks() {
        if key.starts_with(Ask::KEY) && mark.at >= end {
            later.entry(table).or_default().push(key.to_owned());
        }
    }
    for (table, keys) in later {
        store.forget_marks(scope, table, &keys)?;
    }
    Ok(undone)
}

/// Keeps `after` as the newest version of a text, each line that comes
/// back marked as whoever first said it. Says how many lines changed.
fn put(
    store: &mut Store,
    scope: Scope<'_>,
    about: Option<&Name>,
    versions: &[Knowledge],
    after: &Known,
    what: &str,
) -> Result<usize, Error> {
    let Some(newest) = versions.first() else {
        return Ok(0);
    };
    let changes = between(&Known::read(about, &newest.text), after);
    if changes.is_empty() {
        return Ok(0);
    }
    let at = SystemTime::now();
    waiting::write(
        store,
        scope,
        about,
        Write {
            text: &after.to_text(),
            shape: newest.shape.as_deref(),
            by_ai: false,
            what,
            at,
        },
    )?;
    // Oldest first: the first to say a line is whose it is.
    let told: Vec<(bool, Known)> = versions
        .iter()
        .rev()
        .map(|version| (version.by_ai, Known::read(about, &version.text)))
        .collect();
    let by_ai = |key: &str, words: &str| {
        told.iter()
            .find(|(_, known)| {
                let entries = known.entries();
                entries.iter().any(|e| e.key == key && e.words == words)
            })
            .is_some_and(|(by_ai, _)| *by_ai)
    };
    let database = Ledger::database();
    let marked = about.unwrap_or(&database);
    // The AI describes a table on one environment: a line of its that
    // comes back was written where its others were.
    let ledger = store.ledger(scope)?;
    let written_on = ledger
        .marks()
        .filter(|(table, _, mark)| *table == marked && mark.source == Source::Drafted)
        .find_map(|(_, _, mark)| mark.environment);
    let marks: Vec<(String, Mark)> = changes
        .iter()
        .filter_map(|change| {
            let mark = if by_ai(&change.key, change.after.as_ref()?) {
                Mark::new(Source::Drafted, at).on(written_on)
            } else {
                Mark::new(Source::Told, at).by("you")
            };
            Some((change.key.clone(), mark))
        })
        .collect();
    let keys: Vec<String> = changes.iter().map(|change| change.key.clone()).collect();
    // What was checked was the line as it was.
    store.forget_marks(scope, marked, &keys)?;
    store.mark_facts(scope, marked, &marks)?;
    let stale: Vec<String> = keys.iter().flat_map(|key| fits::stale(key)).collect();
    store.forget_fits(scope, marked, &stale)?;
    Ok(changes.len())
}

/// The end of `day` (days since 1970 on this Mac's clock).
pub(super) fn end_of(day: i64, offset: i64) -> SystemTime {
    let secs = (day + 1) * 86_400 - offset;
    SystemTime::UNIX_EPOCH + Duration::from_secs(u64::try_from(secs).unwrap_or(0))
}

/// What a step is called, and who made it.
pub(super) fn title(step: &Step) -> (String, String) {
    let n = u64::try_from(step.lines()).unwrap_or(u64::MAX);
    let tables = u64::try_from(step.parts.len()).unwrap_or(u64::MAX);
    let lines = crate::units::count(n, "line", "lines");
    let across = if tables > 1 {
        format!("{lines} in {tables} places")
    } else {
        lines.clone()
    };
    if &*step.what == super::data::BY_AI {
        let did = if step.only_added() {
            "written"
        } else {
            "changed"
        };
        let whole = step.parts.iter().filter(|p| is_table(p)).count();
        let whole = u64::try_from(whole).unwrap_or(u64::MAX);
        return (
            format!("{lines} {did}"),
            format!("AI, {}", crate::units::count(whole, "table", "tables")),
        );
    }
    if let Some(said) = step.what.strip_prefix(SAID) {
        return (said.to_owned(), format!("You said it. {across}"));
    }
    if let Some(ask) = step.what.strip_prefix(ANSWERED) {
        return (ask.to_owned(), format!("You answered. {across}"));
    }
    (step.what.to_string(), across)
}

fn is_table(part: &Part) -> bool {
    part.about
        .as_ref()
        .is_some_and(|name| !name.table.is_empty())
}

#[cfg(test)]
mod tests {
    use sequelizer_context::facts::{self, Facts};

    use super::*;
    use crate::shell::meaning::kept::keep_facts;

    const SCOPE: Scope<'static> = Scope {
        connection: "database:1",
        database: "",
    };

    fn orders() -> Name {
        Name::new("public", "orders")
    }

    fn facts(note: &str) -> Facts {
        facts::read_table(&format!(
            "row: \"One order\"\ncolumns:\n  note:\n    means: \"{note}\"\n"
        ))
        .unwrap()
    }

    fn keep(store: &mut Store, note: &str, what: &str, by_ai: bool) {
        keep_facts(store, SCOPE, &orders(), None, &facts(note), what, by_ai).unwrap();
    }

    fn note(store: &Store) -> Option<String> {
        let kept = store.knowledge(SCOPE, Some(&orders())).unwrap()?;
        let facts = facts::read_table(&kept.text).unwrap_or_default();
        Some(facts.column("note")?.means.as_ref()?.to_string())
    }

    fn source(store: &Store, key: &str) -> Option<Source> {
        let ledger = store.ledger(SCOPE).unwrap();
        ledger.mark(&orders(), key).map(|mark| mark.source)
    }

    fn newest(store: &Store) -> Step {
        read(store, SCOPE).unwrap().steps.remove(0)
    }

    #[test]
    fn a_step_undone_and_put_back_gives_each_line_to_who_said_it() {
        let mut store = Store::open_in_memory().unwrap();
        keep(&mut store, "the AI's", "Described by AI", true);
        keep(&mut store, "mine", "You said: mine", false);
        assert_eq!(source(&store, "means:note"), Some(Source::Told));

        let step = newest(&store);
        let undone = undo(&mut store, SCOPE, &step).unwrap();
        assert_eq!(undone, Undone { lines: 1, left: 0 });
        assert_eq!(note(&store).as_deref(), Some("the AI's"));
        assert_eq!(source(&store, "means:note"), Some(Source::Drafted));

        let step = newest(&store);
        assert_eq!(&*step.what, "You undid: You said: mine");
        undo(&mut store, SCOPE, &step).unwrap();
        assert_eq!(note(&store).as_deref(), Some("mine"));
        assert_eq!(source(&store, "means:note"), Some(Source::Told));
        assert_eq!(&*newest(&store).what, "You put back: You said: mine");
    }

    #[test]
    fn undoing_the_first_description_leaves_nothing_but_what_was_said_since() {
        let mut store = Store::open_in_memory().unwrap();
        keep(&mut store, "the AI's", "Described by AI", true);
        let described = newest(&store);
        keep(&mut store, "mine", "You said: mine", false);
        let undone = undo(&mut store, SCOPE, &described).unwrap();
        assert_eq!(undone, Undone { lines: 1, left: 1 });
        assert_eq!(note(&store).as_deref(), Some("mine"));
        assert_eq!(source(&store, "row"), None);
    }

    #[test]
    fn an_answer_undone_is_asked_again() {
        let mut store = Store::open_in_memory().unwrap();
        let key = format!("{}Is it real?", Ask::KEY);
        keep(&mut store, "yes", "You answered: Is it real?", false);
        let mark = Mark::new(Source::Told, SystemTime::now());
        store
            .mark_facts(SCOPE, &orders(), &[(key.clone(), mark)])
            .unwrap();
        let step = newest(&store);
        undo(&mut store, SCOPE, &step).unwrap();
        assert_eq!(source(&store, &key), None);
        let step = newest(&store);
        undo(&mut store, SCOPE, &step).unwrap();
        assert_eq!(source(&store, &key), Some(Source::Told));
    }

    #[test]
    fn going_back_to_a_day_is_a_step_too() {
        let mut store = Store::open_in_memory().unwrap();
        keep(&mut store, "first", "You said: first", false);
        // The clock keeps whole seconds.
        std::thread::sleep(Duration::from_millis(1_100));
        let then = SystemTime::now();
        std::thread::sleep(Duration::from_millis(1_100));
        keep(&mut store, "second", "You said: second", false);
        go_back(&mut store, SCOPE, then, "22 Dec").unwrap();
        assert_eq!(note(&store).as_deref(), Some("first"));
        let step = newest(&store);
        assert_eq!(&*step.what, "You went back to 22 Dec");
        undo(&mut store, SCOPE, &step).unwrap();
        assert_eq!(note(&store).as_deref(), Some("second"));
        // Before anything was known: nothing is.
        go_back(&mut store, SCOPE, SystemTime::UNIX_EPOCH, "1 Jan").unwrap();
        assert_eq!(note(&store), None);
        assert_eq!(store.all_knowledge(SCOPE).unwrap(), []);
    }
}
