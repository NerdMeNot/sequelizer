//! What is known, against this environment's own statistics
//! (`sequelizer-context`'s `fits`): the jobs on the store's thread. Both
//! the pages and the answers read it through [`differing`], so a line
//! marked as not used here is never in an answer.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use sequelizer_context::atlas::Ledger;
use sequelizer_context::facts::{self, Facts};
use sequelizer_context::fits::{
    self, Choice, Choices, ColumnStat, Difference, Everywhere, Here, Stats,
};
use sequelizer_context::renamed::{self as rename, Names};
use sequelizer_context::{Catalog, Name, knowledge};
use sequelizer_engine::{Marked, MarkedColumn};
use sequelizer_store::{Environment, Error, Knowledge, Scope, Store, Written};

use super::renamed;
use crate::shell::meaning::kept::{Place, keep_facts};

/// One table's lines that differ here, and what was said of them.
#[derive(Debug, Clone, Default)]
pub(in crate::shell) struct Fit {
    pub differences: Vec<Difference>,
    pub choices: Choices,
}

impl Fit {
    /// The first nobody has said anything of, else the first not settled.
    pub fn open(&self) -> Option<&Difference> {
        let open = fits::unsettled(&self.differences, &self.choices);
        let new = open.iter().find(|d| !self.said(&d.key));
        new.or_else(|| open.first()).copied()
    }

    fn said(&self, key: &str) -> bool {
        matches!(self.choices.get(key), Some(c) if *c != Choice::Asked)
    }
}

/// What differs on `environment`, for each table with anything to say;
/// `facts` and `ledger` are under the `names` it has.
pub(in crate::shell) fn differing(
    store: &Store,
    scope: Scope<'_>,
    environment: &Environment,
    (catalog, facts): (&Catalog, &BTreeMap<Name, Facts>),
    (ledger, names): (&Ledger, &Names),
) -> Result<BTreeMap<Name, Fit>, Error> {
    let (mut stats, _) = store.column_stats(scope)?;
    names.statistics(&mut stats);
    let mut choices: BTreeMap<Name, Choices> = store
        .fit_choices(scope, environment.id)?
        .into_iter()
        .map(|(name, choices)| {
            let choices = names.choices(&name, choices);
            (name, choices)
        })
        .collect();
    let mut fits: BTreeMap<Name, Fit> = facts
        .iter()
        .filter_map(|(name, facts)| {
            let here = Here {
                table: catalog.get(name)?,
                environment: environment.id,
                name: &environment.name,
                ledger,
                stats: &stats,
            };
            let fit = Fit {
                differences: fits::differences(&here, facts),
                choices: choices.remove(name).unwrap_or_default(),
            };
            let says = !fit.differences.is_empty() || !fit.choices.is_empty();
            // The map owns its names.
            says.then(|| (name.clone(), fit))
        })
        .collect();
    // Said for here alone, of a table nothing shared is known about.
    let rest = choices.into_iter().filter(|(name, choices)| {
        catalog.get(name).is_some() && !fits::own(&[], choices).is_empty()
    });
    for (name, choices) in rest {
        fits.entry(name).or_insert_with(|| Fit {
            choices,
            ..Fit::default()
        });
    }
    Ok(fits)
}

/// A line of a table that differs here and nobody has been asked about.
#[derive(Debug, Clone)]
pub(in crate::shell) struct Unasked {
    pub table: Name,
    pub difference: Difference,
    /// The two answers that settle it, in a word or two.
    pub answers: [(String, Choice); 2],
}

/// The columns to ask a server's statistics about, by table.
pub(in crate::shell) type Asked = Vec<(Name, Vec<Box<str>>)>;

/// What is known, as answers use it on one environment.
#[derive(Debug, Default)]
pub(in crate::shell) struct Fitted {
    /// Each text without what doesn't fit here.
    pub written: Vec<Written>,
    /// The lines nobody has been asked about yet.
    pub unasked: Vec<Unasked>,
    /// What to ask this environment's server before relying on it.
    pub wanted: Option<Asked>,
}

/// Every table's facts, and where each came from, under the names this
/// environment has.
pub(super) fn under_names(
    facts: BTreeMap<Name, Facts>,
    ledger: Ledger,
    catalog: &Catalog,
) -> (BTreeMap<Name, Facts>, Ledger, Names) {
    let names = Names::of(&facts, catalog);
    if names.is_empty() {
        return (facts, ledger, names);
    }
    let facts = facts
        .into_iter()
        .map(|(name, facts)| {
            let facts = names.facts(&name, &facts);
            (name, facts)
        })
        .collect();
    (facts, names.ledger(&ledger), names)
}

/// Keeps what a person said of a line of a table on one environment.
pub(in crate::shell) fn choose(
    store: &Store,
    (scope, environment): (Scope<'_>, i64),
    catalog: &Catalog,
    (table, line): (&Name, &str),
    choice: &Choice,
) -> Result<(), Error> {
    let names = renamed::names(store, scope, catalog, table)?;
    let line = names.kept_key(table, line);
    let choice = names.kept_choice(table, choice);
    store.choose_fit(scope, environment, table, &line, &choice)
}

/// Lets go of what was said of a line on one environment.
pub(in crate::shell) fn unchoose(
    store: &Store,
    (scope, environment): (Scope<'_>, i64),
    catalog: &Catalog,
    (table, line): (&Name, &str),
) -> Result<(), Error> {
    let names = renamed::names(store, scope, catalog, table)?;
    let line = names.kept_key(table, line);
    store.unchoose_fit(scope, environment, table, &line)
}

/// `written` as answers use it on `environment`, of the database whose
/// connections are `group`.
pub(in crate::shell) fn fitted(
    store: &Store,
    scope: Scope<'_>,
    (group, environment): (Option<i64>, &Environment),
    catalog: &Catalog,
    written: Vec<Written>,
) -> Result<Fitted, Error> {
    let (all, ..) = crate::shell::meaning::kept::sorted(&written);
    let (all, ledger, names) = under_names(all, store.ledger(scope)?, catalog);
    let fits = differing(
        store,
        scope,
        environment,
        (catalog, &all),
        (&ledger, &names),
    )?;
    let (mut stats, read) = store.column_stats(scope)?;
    names.statistics(&mut stats);
    let wanted = wanted(
        catalog,
        &all,
        stats.get(&environment.id),
        read.get(&environment.id).copied(),
        SystemTime::now(),
    );
    let new: Vec<Written> = fits
        .iter()
        .filter(|(name, _)| !written.iter().any(|w| w.table.as_ref() == Some(name)))
        .map(|(name, fit)| {
            let used = fits::in_use(&Facts::default(), &[], &fit.choices, &environment.name);
            Written {
                table: Some(name.clone()),
                text: used.to_yaml().into(),
                shape: catalog.get(name).map(|t| knowledge::shape(t).into()),
                at: None,
                waiting: false,
            }
        })
        .collect();
    let used = |name: &Name, facts: &Facts| -> Result<Facts, Error> {
        let facts = names.reached(facts);
        let facts = match fits.get(name) {
            Some(fit) => fits::in_use(&facts, &fit.differences, &fit.choices, &environment.name),
            None => facts,
        };
        match catalog.get(name) {
            Some(table) => {
                let at = (group, environment);
                renamed::guarded(store, scope, at, (table, &facts), &ledger)
            }
            None => Ok(facts),
        }
    };
    let mut told: Vec<Written> = Vec::with_capacity(written.len());
    for one in written {
        let text = match &one.table {
            Some(name) => match all.get(name) {
                Some(facts) => Some(used(name, facts)?.to_yaml()),
                None => None,
            },
            None if names.is_empty() => None,
            None => facts::read_database(&one.text)
                .ok()
                .map(|database| names.terms(&database).to_yaml()),
        };
        told.push(match text {
            Some(text) => Written {
                text: text.into(),
                ..one
            },
            None => one,
        });
    }
    told.extend(new);
    let empty = Facts::default();
    let unasked = fits
        .into_iter()
        .flat_map(|(name, fit)| {
            let Fit {
                differences,
                choices,
            } = fit;
            differences
                .into_iter()
                .filter(|d| !choices.contains_key(&d.key))
                .map(|difference| Unasked {
                    answers: fits::in_short(&difference, all.get(&name).unwrap_or(&empty)),
                    // Each is told with its table.
                    table: name.clone(),
                    difference,
                })
                .collect::<Vec<_>>()
        })
        .collect();
    Ok(Fitted {
        written: told,
        unasked,
        wanted,
    })
}

/// Every column marked personal in what is known, for the AI's session to
/// withhold on this environment: under every name it was kept or renamed
/// to, and, where the environment is known, one that looks like a marked
/// one renamed. A name this server lacks does no harm there.
///
/// # Errors
/// Why it can't be known, for a person: a table's facts that can't be read
/// may mark a column, so they are never passed over.
pub(in crate::shell) fn marked(
    store: &Store,
    scope: Scope<'_>,
    here: Option<(Option<i64>, &Environment)>,
    catalog: &Catalog,
) -> Result<Marked, String> {
    let unread = |_: Error| {
        "which columns are personal couldn't be read from Sequelizer's own file, so nothing was read"
            .to_owned()
    };
    let written = store.all_knowledge(scope).map_err(unread)?;
    let damaged = written.iter().find_map(|one| {
        // A schema's own line is kept as a table without a name.
        let table = one.table.as_ref().filter(|name| !name.table.is_empty())?;
        (facts::is_facts(&one.text) && facts::read_table(&one.text).is_err()).then_some(table)
    });
    if let Some(table) = damaged {
        return Err(format!(
            "what is known about {table} can't be read, so which of its columns are personal \
             isn't known and nothing was read; describe {table} again, or go back to an earlier \
             version in its History"
        ));
    }
    let mut all = marked_in(&written);
    if let Some(here) = here {
        // Those a person said aren't personal on this environment.
        let said = store.fit_choices(scope, here.1.id).map_err(unread)?;
        let (facts, ..) = crate::shell::meaning::kept::sorted(&written);
        all.retain(|marked| {
            let name = Name::new(&marked.schema, &marked.table);
            // One renamed is said of under the name it is kept by.
            let kept = facts.get(&name).and_then(|facts| {
                let mut columns = facts.columns.iter();
                columns.find(|c| c.name == marked.column || c.also.contains(&marked.column))
            });
            let choices = said.get(&name);
            !choices
                .zip(kept)
                .is_some_and(|(choices, kept)| fits::not_personal(choices, &kept.name))
        });
        all.extend(marked_in(
            &fitted(store, scope, here, catalog, written)
                .map_err(unread)?
                .written,
        ));
    }
    all.sort_unstable();
    all.dedup();
    Ok(all.into_iter().collect())
}

fn marked_in(written: &[Written]) -> Vec<MarkedColumn> {
    let (facts, ..) = crate::shell::meaning::kept::sorted(written);
    let mut all = Vec::new();
    for (name, facts) in &facts {
        for said in facts.columns.iter().filter(|c| c.personal) {
            let names = std::iter::once(&said.name).chain(&said.also);
            // The session's list owns its names.
            all.extend(names.map(|column| MarkedColumn {
                schema: name.schema.clone(),
                table: name.table.clone(),
                column: column.clone(),
            }));
        }
    }
    all
}

/// The columns to ask this environment's server about; `None` while what
/// it said lately covers them.
pub(super) fn wanted(
    catalog: &Catalog,
    facts: &BTreeMap<Name, Facts>,
    here: Option<&BTreeMap<Name, Stats>>,
    read: Option<SystemTime>,
    now: SystemTime,
) -> Option<Asked> {
    let mut described = false;
    let mut missing = false;
    let mut asked = Vec::new();
    for (name, facts) in facts {
        let Some(table) = catalog.get(name) else {
            continue;
        };
        let has = |column: &str| table.columns.iter().any(|c| *c.name == *column);
        let kept = here.and_then(|h| h.get(name));
        for said in facts.columns.iter().filter(|c| has(&c.name)) {
            described = true;
            missing |= kept.is_none_or(|k| !k.contains_key(&said.name));
        }
        let mut columns = fits::comparable(facts);
        columns.retain(|column| has(column));
        missing |= columns
            .iter()
            .any(|c| kept.and_then(|k| k.get(c)).is_none_or(|stat| !stat.read));
        if !columns.is_empty() {
            // The request owns its names.
            asked.push((name.clone(), columns));
        }
    }
    let old = read.is_none_or(|at| now.duration_since(at).is_ok_and(|ago| ago >= DAY));
    (described && (missing || old)).then_some(asked)
}

/// Keeps what this environment's server said, with the type the catalog
/// gives every described column.
pub(in crate::shell) fn keep_stats(
    store: &mut Store,
    (scope, environment): (Scope<'_>, i64),
    catalog: &Catalog,
    asked: &[(Name, Vec<Box<str>>)],
    mut found: BTreeMap<Name, Stats>,
) -> Result<(), Error> {
    let (facts, ..) = crate::shell::meaning::kept::sorted(&store.all_knowledge(scope)?);
    let (facts, ..) = under_names(facts, Ledger::default(), catalog);
    let asked: BTreeMap<&Name, &[Box<str>]> = asked.iter().map(|(n, c)| (n, &**c)).collect();
    let all: BTreeMap<Name, Stats> = facts
        .iter()
        .filter_map(|(name, facts)| {
            let table = catalog.get(name)?;
            let mut said = found.remove(name).unwrap_or_default();
            let asked = asked.get(name).copied().unwrap_or_default();
            let columns: Stats = table
                .columns
                .iter()
                .filter(|c| facts.column(&c.name).is_some() || asked.contains(&c.name))
                .map(|c| {
                    let stat = ColumnStat {
                        type_name: c.type_name.clone(),
                        read: asked.contains(&c.name),
                        ..said.remove(&c.name).unwrap_or_default()
                    };
                    (c.name.clone(), stat)
                })
                .collect();
            // The map owns its names.
            Some((name.clone(), columns))
        })
        .collect();
    store.keep_column_stats(scope, environment, &all, SystemTime::now())
}

/// Keeps `after`, under the names here, as a table's facts, each changed
/// line as written here;
/// what was said of a line that changed no longer holds.
pub(super) fn keep_here(
    store: &mut Store,
    place: &Place,
    name: &Name,
    shape: Option<&str>,
    after: &Facts,
    (what, by_ai): (&str, bool),
) -> Result<(), Error> {
    let kept = store.knowledge(place.scope(), Some(name))?;
    let before = facts_in(kept.as_ref());
    let after = rename::kept(&before, after);
    keep_as(store, place, name, shape, &after, (what, by_ai))
}

fn facts_in(kept: Option<&Knowledge>) -> Facts {
    kept.and_then(|k| facts::read_table(&k.text).ok())
        .unwrap_or_default()
}

/// [`keep_here`], with `after` under the names it is kept by.
pub(super) fn keep_as(
    store: &mut Store,
    place: &Place,
    name: &Name,
    shape: Option<&str>,
    after: &Facts,
    (what, by_ai): (&str, bool),
) -> Result<(), Error> {
    let scope = place.scope();
    let before = facts_in(store.knowledge(scope, Some(name))?.as_ref());
    keep_facts(store, scope, name, shape, after, what, by_ai)?;
    let changes = facts::changes(&before, after);
    let ledger = store.ledger(scope)?;
    let here = place.environment.as_ref().map(|e| e.id);
    let marks: Vec<_> = changes
        .iter()
        .filter_map(|change| {
            let key = change.field.key();
            // The mark is written back with where.
            let mark = ledger.mark(name, &key)?.clone();
            // One that waited was written where it was described.
            let on = mark.environment.or(here);
            Some((key, mark.on(on)))
        })
        .collect();
    store.mark_facts(scope, name, &marks)?;
    let gone: Vec<String> = changes
        .iter()
        .flat_map(|change| fits::stale(&change.field.key()))
        .collect();
    store.forget_fits(scope, name, &gone)
}

/// Everything the page says of how the database fits this environment.
#[derive(Default)]
pub(super) struct Compared {
    pub fits: BTreeMap<Name, Fit>,
    pub stats: Everywhere,
    /// This environment's id.
    pub here: Option<i64>,
    /// Every environment's name, by its id.
    pub names: BTreeMap<i64, Box<str>>,
    /// The columns to ask the server about, when it is time.
    pub wanted: Option<Asked>,
}

pub(super) fn read(
    store: &Store,
    place: &Place,
    catalog: Option<&Arc<Catalog>>,
    facts: &BTreeMap<Name, Facts>,
    (ledger, names): (&Ledger, &Names),
) -> Result<Compared, Error> {
    let (Some(environment), Some(_), Some(catalog)) = (&place.environment, place.group, catalog)
    else {
        return Ok(Compared::default());
    };
    let scope = place.scope();
    let (mut stats, read) = store.column_stats(scope)?;
    names.statistics(&mut stats);
    Ok(Compared {
        fits: differing(store, scope, environment, (catalog, facts), (ledger, names))?,
        wanted: wanted(
            catalog,
            facts,
            stats.get(&environment.id),
            read.get(&environment.id).copied(),
            SystemTime::now(),
        ),
        stats,
        here: Some(environment.id),
        names: store
            .environments()?
            .into_iter()
            .map(|e| (e.id, e.name))
            .collect(),
    })
}

/// Statistics are asked for again after this long.
const DAY: Duration = Duration::from_hours(24);

#[cfg(test)]
mod tests {
    use super::*;
    use sequelizer_context::{Column, Table};

    #[test]
    fn a_server_is_asked_once_a_day_and_when_there_is_more_to_compare() {
        let name = Name::new("sales", "refunds");
        let catalog = Catalog::new(vec![Table::new(
            name.clone(),
            vec![Column::new("amount", "bigint"), Column::new("note", "text")],
        )]);
        let facts = |yaml: &str| -> BTreeMap<Name, Facts> {
            [(name.clone(), facts::read_table(yaml).unwrap())].into()
        };
        let plain = facts("columns:\n  amount:\n    means: \"Paid back\"\n");
        let cents = facts("columns:\n  amount:\n    unit: cents\n");
        let now = SystemTime::UNIX_EPOCH + DAY * 9;
        let kept = |read: bool| -> BTreeMap<Name, Stats> {
            let stat = ColumnStat {
                read,
                ..ColumnStat::default()
            };
            [(name.clone(), [("amount".into(), stat)].into())].into()
        };
        let asked = |facts: &BTreeMap<Name, Facts>, here: Option<&_>, read| {
            wanted(&catalog, facts, here, read, now)
        };
        assert_eq!(asked(&BTreeMap::new(), None, None), None, "nothing known");
        assert_eq!(asked(&plain, None, None), Some(Vec::new()));
        assert_eq!(asked(&plain, Some(&kept(false)), Some(now)), None);
        // A unit was said since: that column's statistics count now.
        let more = Some(vec![(name.clone(), vec!["amount".into()])]);
        assert_eq!(asked(&cents, Some(&kept(false)), Some(now)), more);
        assert_eq!(asked(&cents, Some(&kept(true)), Some(now)), None);
        assert_eq!(asked(&cents, Some(&kept(true)), Some(now - DAY)), more);
    }

    /// Marked under a name another environment has, a column is withheld
    /// under every name it goes by.
    #[test]
    fn a_marked_column_is_withheld_under_each_of_its_names() {
        let mut store = Store::open_in_memory().unwrap();
        let name = Name::new("sales", "shipments");
        let catalog = Catalog::new(vec![Table::new(
            name.clone(),
            vec![Column::new("tracking_number", "text")],
        )]);
        let scope = Scope {
            connection: "database:1",
            database: "",
        };
        let write = sequelizer_store::Write {
            text: "# sequelizer facts 1\ncolumns:\n  tracking:\n    personal: yes\n    \
                   also_named: [tracking_number]\n  weight:\n    unit: grams\n",
            shape: None,
            by_ai: true,
            what: "Described",
            at: SystemTime::now(),
        };
        store.write_knowledge(scope, Some(&name), write).unwrap();
        let environments = store.environments().unwrap();
        let here = environments.first().map(|here| (Some(1), here));
        for here in [None, here] {
            let marked = marked(&store, scope, here, &catalog).unwrap();
            let columns: Vec<&str> = marked.columns().iter().map(|c| &*c.column).collect();
            assert_eq!(columns, ["tracking", "tracking_number"]);
        }

        // Facts that can't be read may mark a column: nothing is read.
        let damaged = sequelizer_store::Write {
            text: "# sequelizer facts 1\ncolumns:\n  tracking:\n    personal: perhaps\n",
            shape: None,
            by_ai: false,
            what: "Damaged",
            at: SystemTime::now(),
        };
        store.write_knowledge(scope, Some(&name), damaged).unwrap();
        let refused = marked(&store, scope, here, &catalog).unwrap_err();
        assert!(refused.contains("sales.shipments"), "{refused}");
    }

    /// Not personal on one environment, a column is read there under every
    /// name it has, and withheld everywhere else.
    #[test]
    fn a_column_not_personal_here_is_still_withheld_elsewhere() {
        let mut store = Store::open_in_memory().unwrap();
        let name = Name::new("sales", "shipments");
        let catalog = Catalog::new(vec![Table::new(
            name.clone(),
            vec![Column::new("tracking_number", "text")],
        )]);
        let scope = Scope {
            connection: "database:1",
            database: "",
        };
        let write = sequelizer_store::Write {
            text: "# sequelizer facts 1\ncolumns:\n  tracking:\n    personal: yes\n    \
                   also_named: [tracking_number]\n  email:\n    personal: yes\n",
            shape: None,
            by_ai: true,
            what: "Described",
            at: SystemTime::now(),
        };
        store.write_knowledge(scope, Some(&name), write).unwrap();
        let environments = store.environments().unwrap();
        let (here, there) = (&environments[0], &environments[1]);
        let key = fits::personal_key("tracking_number");
        choose(
            &store,
            (scope, here.id),
            &catalog,
            (&name, &key),
            &Choice::NotPersonal,
        )
        .unwrap();
        let withheld = |on: &Environment| -> Vec<Box<str>> {
            let marked = marked(&store, scope, Some((Some(1), on)), &catalog).unwrap();
            marked.columns().iter().map(|c| c.column.clone()).collect()
        };
        assert_eq!(withheld(here), [Box::<str>::from("email")]);
        assert_eq!(
            withheld(there),
            ["email", "tracking", "tracking_number"].map(Box::<str>::from)
        );
        // With no environment known, nothing is let through.
        let marked = marked(&store, scope, None, &catalog).unwrap();
        assert_eq!(marked.columns().len(), 3);
    }

    /// An answer asked before this server's statistics are in knows to ask
    /// for them first, and doesn't use the line once they are.
    #[test]
    fn a_line_is_relied_on_only_once_this_server_was_asked() {
        let mut store = Store::open_in_memory().unwrap();
        let name = Name::new("sales", "refunds");
        let catalog = Catalog::new(vec![Table::new(
            name.clone(),
            vec![Column::new("amount", "numeric")],
        )]);
        let scope = Scope {
            connection: "database:1",
            database: "",
        };
        let cents = facts::read_table("columns:\n  amount:\n    unit: cents\n").unwrap();
        let write = sequelizer_store::Write {
            text: &cents.to_yaml(),
            shape: None,
            by_ai: true,
            what: "Described",
            at: SystemTime::now(),
        };
        store.write_knowledge(scope, Some(&name), write).unwrap();
        let here = store.environments().unwrap().pop().unwrap();
        let fit = |store: &Store| {
            let written = store.all_knowledge(scope).unwrap();
            let fitted = fitted(store, scope, (None, &here), &catalog, written).unwrap();
            let facts = facts::read_table(&fitted.written[0].text).unwrap();
            (facts.column("amount").and_then(|c| c.unit), fitted.wanted)
        };
        let (unit, wanted) = fit(&store);
        assert!(unit.is_some());
        let asked = wanted.expect("this server hasn't been asked");
        let decimals = ColumnStat {
            decimals: Some(true),
            ..ColumnStat::default()
        };
        let found = [(name, [("amount".into(), decimals)].into())].into();
        keep_stats(&mut store, (scope, here.id), &catalog, &asked, found).unwrap();
        assert_eq!(fit(&store), (None, None));
    }
}
