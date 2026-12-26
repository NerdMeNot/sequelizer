//! Changes waiting for a person, on the store's thread. A line nobody had
//! is kept as it is written; one that would change or take away a line
//! already there waits until a person keeps it or leaves it, and answers
//! go on using the line there is. What waits is kept beside each text as
//! the whole text with every change made, so what differs is exactly what
//! waits: [`write`] holds that true whatever else is written meanwhile.

use std::time::SystemTime;

use sequelizer_context::atlas::{Check, Ledger, Mark, Source};
use sequelizer_context::facts::Facts;
use sequelizer_context::history::{Known, LineChange, between};
use sequelizer_context::renamed::Names;
use sequelizer_context::{Catalog, Name, knowledge};
use sequelizer_store::{Error, Proposal, Scope, Store, Write, Written};

use super::fit::keep_as;
use super::kept::Place;

/// What History says of changes kept.
pub(super) const KEPT: &str = "You kept the AI's changes";
/// What a waiting line's mark and checks start with.
pub(in crate::shell) const PROPOSED: &str = "proposed:";

/// What waits for one text: a table's, a schema's (no table name) or the
/// database's own (`None`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Waiting {
    pub about: Option<Name>,
    /// Under the names of this environment.
    pub lines: Vec<LineChange>,
    /// What it was worked out from.
    pub why: Box<str>,
}

/// Changes to propose for one text, as it is kept.
pub(super) struct Proposing {
    /// The whole text with every change made.
    pub to: Known,
    /// Each changed line's key and where it came from.
    pub marks: Vec<(String, Mark)>,
    pub checks: Vec<(String, Check)>,
    pub why: Box<str>,
}

/// One text's changes left as they were, to put back: what waited, the
/// text then, and the marks that were on its lines.
#[derive(Debug, Clone)]
pub(super) struct Left {
    about: Option<Name>,
    proposal: Proposal,
    then: Known,
    marks: Vec<(String, Option<Mark>)>,
}

/// What a press came to.
#[derive(Debug, Default)]
pub(super) struct Settled {
    pub lines: usize,
    /// Only where they were left.
    pub left: Vec<Left>,
}

fn proposed(key: &str) -> String {
    format!("{PROPOSED}{key}")
}

/// Whose marks a text's are.
fn marked(about: Option<&Name>) -> Name {
    about.map_or_else(Ledger::database, Clone::clone)
}

fn now(store: &Store, scope: Scope<'_>, about: Option<&Name>) -> Result<Known, Error> {
    let kept = store.knowledge(scope, about)?;
    Ok(Known::read(about, kept.as_ref().map_or("", |k| &*k.text)))
}

/// Writes a text's newest version. What waited for it goes on waiting,
/// but for the lines this version says something else of.
pub(in crate::shell) fn write(
    store: &mut Store,
    scope: Scope<'_>,
    about: Option<&Name>,
    write: Write<'_>,
) -> Result<i64, Error> {
    let Some(proposal) = store.knowledge_proposal(scope, about)? else {
        return store.write_knowledge(scope, about, write);
    };
    let before = now(store, scope, about)?;
    let after = Known::read(about, write.text);
    let wanted = Known::read(about, &proposal.text);
    // Changed by hand to other words: the proposal's mark isn't theirs.
    let entries = after.entries();
    let overtaken: Vec<String> = between(&before, &wanted)
        .into_iter()
        .filter(|line| {
            let says = entries.iter().find(|e| e.key == line.key).map(|e| &e.words);
            says != line.before.as_ref() && says != line.after.as_ref()
        })
        .map(|line| proposed(&line.key))
        .collect();
    let id = store.write_knowledge(scope, about, write)?;
    store.forget_marks(scope, &marked(about), &overtaken)?;
    let still = after.undone(&wanted, &before);
    if !between(&after, &still).is_empty() {
        store.propose_knowledge(
            scope,
            about,
            &Proposal {
                base: Some(id),
                text: still.to_text().into(),
                ..proposal
            },
        )?;
    }
    Ok(id)
}

/// Leaves `proposing` waiting for a person, in place of what waited for
/// that text before.
pub(super) fn propose(
    store: &mut Store,
    scope: Scope<'_>,
    about: Option<&Name>,
    proposing: Proposing,
) -> Result<(), Error> {
    let name = marked(about);
    let earlier: Vec<String> = store
        .ledger(scope)?
        .marks()
        .filter(|(table, key, _)| **table == name && key.starts_with(PROPOSED))
        .map(|(_, key, _)| key.to_owned())
        .collect();
    store.forget_marks(scope, &name, &earlier)?;
    let kept = store.knowledge(scope, about)?;
    let before = Known::read(about, kept.as_ref().map_or("", |k| &*k.text));
    if between(&before, &proposing.to).is_empty() {
        store.drop_knowledge_proposal(scope, about)?;
        return Ok(());
    }
    store.propose_knowledge(
        scope,
        about,
        &Proposal {
            base: kept.map(|k| k.id),
            text: proposing.to.to_text().into(),
            why: proposing.why,
            at: SystemTime::now(),
        },
    )?;
    let waiting = |(key, said): (String, _)| (proposed(&key), said);
    let marks: Vec<_> = proposing.marks.into_iter().map(waiting).collect();
    store.mark_facts(scope, &name, &marks)?;
    let checks: Vec<_> = proposing
        .checks
        .into_iter()
        .map(|(key, check)| (proposed(&key), check))
        .collect();
    store.check_facts(scope, &name, &checks)
}

/// Whether what waits can't be read (a newer Sequelizer's, or damaged)
/// where the text there is can: then none of it is offered.
fn unreadable(before: &Known, wanted: &Known) -> bool {
    matches!(wanted, Known::Prose(_)) && !matches!(before, Known::Prose(_))
}

/// Everything that waits, the database's own first, under the names here.
pub(super) fn read(
    store: &Store,
    scope: Scope<'_>,
    written: &[Written],
    names: &Names,
) -> Result<Vec<Waiting>, Error> {
    let mut all = Vec::new();
    for text in written.iter().filter(|w| w.waiting) {
        let about = text.table.as_ref();
        let Some(proposal) = store.knowledge_proposal(scope, about)? else {
            continue;
        };
        let here = |text: &str| match (Known::read(about, text), about) {
            (Known::Table(facts), Some(name)) => Known::Table(names.facts(name, &facts)),
            (known, _) => known,
        };
        let (before, wanted) = (here(&text.text), here(&proposal.text));
        let lines = between(&before, &wanted);
        if !lines.is_empty() && !unreadable(&before, &wanted) {
            all.push(Waiting {
                // The page's own copy: the texts are let go.
                about: about.cloned(),
                lines,
                why: proposal.why,
            });
        }
    }
    Ok(all)
}

/// The lines a press is about: some of one text's, or all there is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Which {
    All,
    /// All of one text's.
    Text(Option<Name>),
    /// One line of it, by its key here.
    Line(Option<Name>, String),
}

/// Keeps the changes `which` says, or leaves the lines as they are, as
/// the person's: the AI doesn't offer to change those again.
pub(super) fn settle(
    store: &mut Store,
    place: &Place,
    catalog: &Catalog,
    which: &Which,
    keep: bool,
) -> Result<Settled, Error> {
    let texts: Vec<Option<Name>> = match which {
        Which::All => {
            let written = store.all_knowledge(place.scope())?;
            let waiting = written.into_iter().filter(|w| w.waiting);
            waiting.map(|w| w.table).collect()
        }
        Which::Text(about) | Which::Line(about, _) => vec![about.clone()],
    };
    let mut settled = Settled::default();
    for about in &texts {
        let about = about.as_ref();
        let Some(proposal) = store.knowledge_proposal(place.scope(), about)? else {
            continue;
        };
        let before = now(store, place.scope(), about)?;
        if unreadable(&before, &Known::read(about, &proposal.text)) {
            continue;
        }
        let line = match (which, about.and_then(|name| catalog.get(name)), &before) {
            // Kept under the name it had first.
            (Which::Line(_, key), Some(table), Known::Table(facts)) => {
                Some(Names::of_table(facts, table).kept_key(&table.name, key))
            }
            (Which::Line(_, key), ..) => Some(key.clone()),
            _ => None,
        };
        let picked = |key: &str| line.as_deref().is_none_or(|line| line == key);
        let one = One {
            about,
            before,
            proposal,
        };
        if keep {
            settled.lines += one.keep(store, place, catalog, picked)?;
        } else if let Some((lines, left)) = one.leave(store, place.scope(), picked)? {
            settled.lines += lines;
            settled.left.push(left);
        }
    }
    Ok(settled)
}

/// One text, and what waits for it.
struct One<'a> {
    about: Option<&'a Name>,
    before: Known,
    proposal: Proposal,
}

impl One<'_> {
    fn keep(
        self,
        store: &mut Store,
        place: &Place,
        catalog: &Catalog,
        picked: impl Fn(&str) -> bool,
    ) -> Result<usize, Error> {
        let scope = place.scope();
        let after = self
            .before
            .taking(&Known::read(self.about, &self.proposal.text), picked);
        let lines = between(&self.before, &after);
        if lines.is_empty() {
            return Ok(0);
        }
        if let (Known::Table(facts), Some(name)) = (&after, self.about) {
            let shape = catalog.get(name).map(knowledge::shape);
            keep_as(store, place, name, shape.as_deref(), facts, (KEPT, true))?;
            return Ok(lines.len());
        }
        let name = marked(self.about);
        let ledger = store.ledger(scope)?;
        let at = SystemTime::now();
        write(
            store,
            scope,
            self.about,
            Write {
                text: &after.to_text(),
                shape: None,
                by_ai: true,
                what: KEPT,
                at,
            },
        )?;
        let (said, gone): (Vec<_>, Vec<_>) = lines.iter().partition(|l| l.after.is_some());
        let marks: Vec<(String, Mark)> = said
            .iter()
            .map(|line| {
                let mark = ledger.mark(&name, &proposed(&line.key));
                // The mark is written back under the line's own key.
                let mark = mark.map_or_else(|| Mark::new(Source::Drafted, at), Clone::clone);
                (line.key.clone(), mark)
            })
            .collect();
        store.mark_facts(scope, &name, &marks)?;
        let gone = gone.iter().map(|line| line.key.clone());
        let waited = lines.iter().map(|line| proposed(&line.key));
        let forget: Vec<String> = gone.chain(waited).collect();
        store.forget_marks(scope, &name, &forget)?;
        Ok(lines.len())
    }

    fn leave(
        self,
        store: &mut Store,
        scope: Scope<'_>,
        picked: impl Fn(&str) -> bool,
    ) -> Result<Option<(usize, Left)>, Error> {
        let wanted = Known::read(self.about, &self.proposal.text);
        let lines: Vec<LineChange> = between(&self.before, &wanted)
            .into_iter()
            .filter(|line| picked(&line.key))
            .collect();
        if lines.is_empty() {
            return Ok(None);
        }
        let name = marked(self.about);
        let ledger = store.ledger(scope)?;
        let marks: Vec<(String, Option<Mark>)> = lines
            .iter()
            .flat_map(|line| [line.key.clone(), proposed(&line.key)])
            .map(|key| {
                // What it was goes with the way back.
                let mark = ledger.mark(&name, &key).cloned();
                (key, mark)
            })
            .collect();
        let at = SystemTime::now();
        let yours: Vec<(String, Mark)> = lines
            .iter()
            .filter(|line| line.before.is_some())
            .map(|line| {
                let on = ledger.mark(&name, &line.key).and_then(|m| m.environment);
                let mark = Mark::new(Source::Told, at).by("you").on(on);
                (line.key.clone(), mark)
            })
            .collect();
        store.mark_facts(scope, &name, &yours)?;
        let theirs: Vec<String> = lines.iter().map(|line| proposed(&line.key)).collect();
        store.forget_marks(scope, &name, &theirs)?;
        let still = wanted.taking(&self.before, picked);
        if between(&self.before, &still).is_empty() {
            store.drop_knowledge_proposal(scope, self.about)?;
        } else {
            let proposal = Proposal {
                text: still.to_text().into(),
                // What waits is put back whole if this is undone.
                ..self.proposal.clone()
            };
            store.propose_knowledge(scope, self.about, &proposal)?;
        }
        let left = Left {
            about: self.about.cloned(),
            proposal: self.proposal,
            then: self.before,
            marks,
        };
        Ok(Some((lines.len(), left)))
    }
}

/// Puts what was left back to wait, but for the lines that say something
/// else since.
pub(super) fn wait_again(
    store: &mut Store,
    scope: Scope<'_>,
    left: Vec<Left>,
) -> Result<(), Error> {
    for one in left {
        let about = one.about.as_ref();
        let name = marked(about);
        let kept = store.knowledge(scope, about)?;
        let now = Known::read(about, kept.as_ref().map_or("", |k| &*k.text));
        let wanted = Known::read(about, &one.proposal.text);
        let still = now.undone(&wanted, &one.then);
        if between(&now, &still).is_empty() {
            continue;
        }
        store.propose_knowledge(
            scope,
            about,
            &Proposal {
                base: kept.map(|k| k.id),
                text: still.to_text().into(),
                ..one.proposal
            },
        )?;
        let (had, hadnt): (Vec<_>, Vec<_>) = one.marks.into_iter().partition(|(_, m)| m.is_some());
        let had: Vec<(String, Mark)> = had
            .into_iter()
            .filter_map(|(key, mark)| Some((key, mark?)))
            .collect();
        store.mark_facts(scope, &name, &had)?;
        let hadnt: Vec<String> = hadnt.into_iter().map(|(key, _)| key).collect();
        store.forget_marks(scope, &name, &hadnt)?;
    }
    Ok(())
}

/// `before` with only what `after` adds to it: what is kept at once.
pub(super) fn only_added(before: &Known, after: &Known) -> Known {
    let added: Vec<String> = between(before, after)
        .into_iter()
        .filter(|line| line.before.is_none())
        .map(|line| line.key)
        .collect();
    before.taking(after, |key| added.iter().any(|one| one == key))
}

/// The facts a table's text holds; none in one that isn't facts.
pub(super) fn facts_of(known: Known) -> Facts {
    match known {
        Known::Table(facts) => facts,
        _ => Facts::default(),
    }
}

#[cfg(test)]
mod tests {
    use sequelizer_context::{Column, Table, facts};
    use sequelizer_sql::Dialect;

    use super::super::data::{Written, keep_table};
    use super::super::kept::keep_facts;
    use super::*;

    const FIRST: &str = "row: \"One order\"\ncolumns:\n  note: \"A note\"\n  \
                         total:\n    means: \"What was paid\"\n    unit: cents\n";

    fn place() -> Place {
        Place {
            key: ("database:1".into(), "".into()),
            group: None,
            connection: None,
            label: "shop".into(),
            database: "shop".into(),
            environment: None,
            dialect: Dialect::Postgres,
            comments: true,
        }
    }

    fn orders() -> Table {
        let columns = vec![Column::new("note", "text"), Column::new("total", "int")];
        Table::new(Name::new("sales", "orders"), columns)
    }

    /// The table described as `yaml`: what is kept of it, and what waits.
    fn describe(store: &mut Store, yaml: &str) -> (Facts, Vec<(String, String)>) {
        let written = Written {
            table: orders(),
            draft: facts::read_draft(yaml).unwrap(),
            held: Vec::new(),
            from: "Its names".into(),
            model: None,
            environment: "local".into(),
        };
        keep_table(store, &place(), &written).unwrap();
        (kept(store), waits(store))
    }

    fn kept(store: &Store) -> Facts {
        facts_of(now(store, place().scope(), Some(&orders().name)).unwrap())
    }

    /// Each line that waits, and what it would say.
    fn waits(store: &Store) -> Vec<(String, String)> {
        let written = store.all_knowledge(place().scope()).unwrap();
        let waiting = read(store, place().scope(), &written, &Names::default()).unwrap();
        let lines = waiting.into_iter().flat_map(|text| text.lines);
        lines
            .map(|line| (line.key, line.after.unwrap_or_default()))
            .collect()
    }

    fn means(facts: &Facts, column: &str) -> String {
        let said = facts.column(column).and_then(|c| c.means.as_ref());
        said.map_or_default(ToString::to_string)
    }

    fn press(store: &mut Store, which: &Which, keep: bool) -> Settled {
        let catalog = Catalog::new(vec![orders()]);
        settle(store, &place(), &catalog, which, keep).unwrap()
    }

    fn line(key: &str) -> Which {
        Which::Line(Some(orders().name), key.to_owned())
    }

    fn source(store: &Store, key: &str) -> Option<Source> {
        let ledger = store.ledger(place().scope()).unwrap();
        ledger.mark(&orders().name, key).map(|mark| mark.source)
    }

    const AGAIN: &str = "row: \"One order\"\ncolumns:\n  note: \"For the courier\"\n  \
                         total:\n    means: \"What was paid\"\n    unit: money\n    \
                         currency: EUR\n";

    #[test]
    fn what_is_new_is_kept_and_what_would_change_waits() {
        let mut store = Store::open_in_memory().unwrap();
        let (first, waiting) = describe(&mut store, FIRST);
        assert_eq!(means(&first, "note"), "A note");
        assert_eq!(waiting, [], "nothing was there to change");

        let (still, waiting) = describe(&mut store, AGAIN);
        assert_eq!(means(&still, "note"), "A note");
        assert_eq!(source(&store, "currency:total"), Some(Source::Drafted));
        let keys: Vec<&str> = waiting.iter().map(|(key, _)| &**key).collect();
        assert_eq!(keys, ["means:note", "unit:total"]);

        // The same again: nothing more, nothing less.
        let (_, waiting) = describe(&mut store, FIRST);
        let keys: Vec<&str> = waiting.iter().map(|(key, _)| &**key).collect();
        assert_eq!(keys, ["currency:total"], "only what this one would change");
    }

    #[test]
    fn a_change_kept_is_the_ais_and_the_rest_goes_on_waiting() {
        let mut store = Store::open_in_memory().unwrap();
        describe(&mut store, FIRST);
        describe(&mut store, AGAIN);
        assert_eq!(press(&mut store, &line("means:note"), true).lines, 1);
        assert_eq!(means(&kept(&store), "note"), "For the courier");
        assert_eq!(source(&store, "means:note"), Some(Source::Drafted));
        assert_eq!(waits(&store).len(), 1);
        // Pressed twice: the first did it.
        assert_eq!(press(&mut store, &line("means:note"), true).lines, 0);
        assert_eq!(press(&mut store, &Which::All, true).lines, 1);
        assert_eq!(waits(&store), []);
    }

    #[test]
    fn a_line_left_is_the_persons_and_can_wait_again() {
        let mut store = Store::open_in_memory().unwrap();
        describe(&mut store, FIRST);
        describe(&mut store, AGAIN);
        let settled = press(&mut store, &line("means:note"), false);
        assert_eq!(means(&kept(&store), "note"), "A note");
        assert_eq!(source(&store, "means:note"), Some(Source::Told));
        assert_eq!(waits(&store).len(), 1);
        // Described again, that line isn't offered.
        let (_, waiting) = describe(&mut store, AGAIN);
        assert_eq!(waiting.len(), 1);

        wait_again(&mut store, place().scope(), settled.left).unwrap();
        assert_eq!(waits(&store).len(), 2);
        assert_eq!(source(&store, "means:note"), Some(Source::Drafted));
        assert_eq!(source(&store, "proposed:means:note"), Some(Source::Drafted));
    }

    #[test]
    fn what_cant_be_read_is_never_offered() {
        let mut store = Store::open_in_memory().unwrap();
        describe(&mut store, FIRST);
        let odd = Proposal {
            base: None,
            text: "# sequelizer facts 1\ncolumns:\n  total:\n    unit: parsecs\n".into(),
            why: "A newer one's".into(),
            at: SystemTime::now(),
        };
        let name = orders().name;
        store
            .propose_knowledge(place().scope(), Some(&name), &odd)
            .unwrap();
        assert_eq!(waits(&store), []);
        assert_eq!(press(&mut store, &Which::All, true).lines, 0);
        assert_eq!(means(&kept(&store), "note"), "A note");
    }

    #[test]
    fn a_line_written_by_hand_meanwhile_is_the_persons() {
        let mut store = Store::open_in_memory().unwrap();
        describe(&mut store, FIRST);
        describe(&mut store, AGAIN);
        let mine = kept(&store).to_yaml().replace("A note", "Mine");
        let mine = facts::read_table(&mine).unwrap();
        let (place, name) = (place(), orders().name);
        keep_facts(
            &mut store,
            place.scope(),
            &name,
            None,
            &mine,
            "You edited",
            false,
        )
        .unwrap();
        assert_eq!(source(&store, "means:note"), Some(Source::Told));
        let left = waits(&store);
        assert_eq!(left.len(), 1, "the other still waits: {left:?}");
        press(&mut store, &Which::All, true);
        assert_eq!(means(&kept(&store), "note"), "Mine");
    }
}
