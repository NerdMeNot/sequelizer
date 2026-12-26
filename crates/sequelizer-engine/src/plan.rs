//! A query plan as the engine reported it, in any engine's words: its
//! steps in tree order, what each was expected to do and (when the
//! statement ran) what it did. The plan screen reads this; the driver
//! fills it from its engine's own format.

/// What the person asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Explain {
    /// The plan only: nothing runs.
    Plan,
    /// Run it, rolled back, for actual rows, times and buffers.
    Run,
}

/// How a plan was obtained, which says what its numbers mean.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanKind {
    /// Planned, not run: costs and row estimates only.
    Estimated,
    /// Run (and rolled back): actual rows, times and buffers too.
    Analyzed,
    /// Planned for any values of its parameters, not run.
    Generic,
}

/// A step in plain words, as the driver says it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plain {
    /// "Read orders".
    pub does: Box<str>,
    /// The same, to finish a sentence: "reading orders".
    pub doing: Box<str>,
    /// "by status", "every row".
    pub how: Option<Box<str>>,
}

/// One step of a plan.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    /// How deep in the tree: the root is 0.
    pub depth: usize,
    pub plain: Plain,
    /// What it does, in the engine's words: "Seq Scan", "Hash Join".
    pub operation: Box<str>,
    /// What it works on: `on order_items i`, `using orders_pkey on orders o`.
    pub target: Option<Box<str>>,
    /// Its conditions and keys as the engine writes them:
    /// `Hash Cond: (i.order_id = o.id)`, `Sort Key: o.placed_at DESC`.
    pub details: Vec<Box<str>>,
    /// The planner's cost for this step and everything under it, in the
    /// engine's own units.
    pub cost: f64,
    /// The rows the planner expected this step to return, per loop.
    pub estimated_rows: f64,
    /// What it did, when the statement ran.
    pub actual: Option<Actual>,
    /// Pages it found in memory and read from disk, when the statement ran.
    pub buffers: Option<Buffers>,
}

/// What a step did when the statement ran.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Actual {
    /// Rows returned per loop, where the engine says.
    pub rows: Option<f64>,
    /// How many times it ran; 0 when it never did.
    pub loops: f64,
    /// Time to its last row, per loop, in milliseconds.
    pub total_ms: f64,
    /// How many processes ran its loops side by side: 1, or under a
    /// parallel gather the workers and the leader. Their loops overlap in
    /// time, so time over all loops is divided by this; rows are not.
    pub processes: f64,
}

/// Pages a step touched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Buffers {
    /// Found in the engine's memory.
    pub hit: u64,
    /// Read from the operating system (its cache or the disk).
    pub read: u64,
}

impl Actual {
    /// Rows over all its loops.
    #[must_use]
    pub fn all_rows(&self) -> Option<f64> {
        self.rows.map(|rows| rows * self.loops)
    }

    /// Time over all its loops, as the clock on the wall saw it.
    #[must_use]
    pub fn all_ms(&self) -> f64 {
        self.total_ms * self.loops / self.processes.max(1.0)
    }
}

/// A plan: its steps in tree order (each step's children follow it, one
/// level deeper), and what the run as a whole took.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub kind: PlanKind,
    pub steps: Vec<Step>,
    /// Time spent planning, in milliseconds, when the engine says.
    pub planning_ms: Option<f64>,
    /// Time spent running, in milliseconds, when the statement ran.
    pub execution_ms: Option<f64>,
    /// It inserts, updates, deletes or merges rows: running it for its
    /// actual numbers does that work (and holds those locks) before it is
    /// rolled back.
    pub writes: bool,
}

/// What a change to a statement does to its plan, from the planner
/// alone: the rows it expects (for a write, the rows it changes) and its
/// cost, after and, when the statement before could be planned, before.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Effect {
    pub rows: f64,
    pub cost: f64,
    pub was: Option<(f64, f64)>,
    pub writes: bool,
}

/// A change costs "more" past this factor of what it cost before.
const COSTLIER: f64 = 2.0;

impl Effect {
    /// `after` against what the statement before reached (see
    /// [`Plan::reach`]); nothing if `after` has no steps.
    #[must_use]
    pub fn of(was: Option<(f64, f64)>, after: &Plan) -> Option<Self> {
        let (rows, cost) = after.reach()?;
        Some(Self {
            rows,
            cost,
            was,
            writes: after.writes,
        })
    }

    /// How many times what it cost before, when that is notably more.
    #[must_use]
    pub fn costlier(&self) -> Option<f64> {
        let (_, was) = self.was?;
        let times = self.cost / was.max(f64::MIN_POSITIVE);
        (times >= COSTLIER).then_some(times)
    }
}

/// How a driver says a step reads all of a table.
const EVERY_ROW: &str = "every row";

/// A step's row estimate is "off" past this factor either way.
const MISJUDGED: f64 = 10.0;

/// A step taking more than this share of the whole is most of it, and
/// past the second, all of it.
const MOST: f64 = 0.5;
const ALL: f64 = 0.95;

impl Plan {
    /// Where the time goes (or would, for a plan that wasn't run), said in
    /// a sentence.
    #[must_use]
    pub fn headline(&self) -> String {
        if !self.is_weighed() {
            return self.reads_said();
        }
        let is = match self.kind {
            PlanKind::Analyzed => "is",
            PlanKind::Estimated | PlanKind::Generic => "would be",
        };
        let worst = self.worst().and_then(|at| {
            let share = *self.shares().get(at)?;
            Some((share, &self.steps.get(at)?.plain.doing))
        });
        match worst {
            Some((share, doing)) if share > ALL => format!("Nearly all of it {is} {doing}"),
            Some((share, doing)) if share > MOST => format!("Most of it {is} {doing}"),
            _ => "No one step takes most of it".to_owned(),
        }
    }

    /// Whether the engine says what each step took, or would cost. Some
    /// only say which steps there are, and time the whole.
    #[must_use]
    pub fn is_weighed(&self) -> bool {
        match self.kind {
            PlanKind::Analyzed => {
                self.steps.len() < 2 || self.steps.iter().skip(1).any(|s| s.actual.is_some())
            }
            PlanKind::Estimated | PlanKind::Generic => self
                .steps
                .iter()
                .any(|s| s.cost > 0.0 || s.estimated_rows > 0.0),
        }
    }

    /// What it reads, for a plan whose steps weren't weighed.
    fn reads_said(&self) -> String {
        let read = |step: &&Step| step.plain.how.is_some();
        let whole: Vec<&str> = self
            .steps
            .iter()
            .filter(|step| {
                let how = step.plain.how.as_deref();
                how.is_some_and(|how| how.starts_with(EVERY_ROW))
            })
            .map(|step| step.plain.does.trim_start_matches("Read "))
            .collect();
        match whole.as_slice() {
            [] if self.steps.iter().any(|step| read(&step)) => {
                "It looks up only the rows it needs".to_owned()
            }
            [] => "It reads no table".to_owned(),
            whole => format!("It goes through every row of {}", whole.join(" and ")),
        }
    }

    /// The rows the whole plan expects, and its cost: none without steps,
    /// or where the engine expects nothing. A write's top step returns no
    /// rows: the rows it changes are its input's.
    #[must_use]
    pub fn reach(&self) -> Option<(f64, f64)> {
        let top = self.steps.first()?;
        if self.kind != PlanKind::Analyzed && !self.is_weighed() {
            return None;
        }
        let rows = if self.writes {
            self.children(0)
                .next()
                .and_then(|at| self.steps.get(at))
                .map_or(top.estimated_rows, |input| input.estimated_rows)
        } else {
            top.estimated_rows
        };
        Some((rows, top.cost))
    }

    /// The steps directly under step `at`.
    pub fn children(&self, at: usize) -> impl Iterator<Item = usize> + '_ {
        let depth = self.steps.get(at).map_or(0, |s| s.depth);
        self.steps
            .iter()
            .enumerate()
            .skip(at + 1)
            .take_while(move |(_, s)| s.depth > depth)
            .filter(move |(_, s)| s.depth == depth + 1)
            .map(|(i, _)| i)
    }

    /// Time step `at` took itself, without the steps under it, over all
    /// its loops: what to look at first. `None` unless the statement ran.
    #[must_use]
    pub fn self_ms(&self, at: usize) -> Option<f64> {
        let own = self.steps.get(at)?.actual?.all_ms();
        let under: f64 = self
            .children(at)
            .filter_map(|c| self.steps.get(c)?.actual.map(|a| a.all_ms()))
            .sum();
        // Parallel workers and shared subplans can make the children add
        // up to more than the parent; a step never took less than nothing.
        Some((own - under).max(0.0))
    }

    /// Cost of step `at` itself, without the steps under it.
    #[must_use]
    pub fn self_cost(&self, at: usize) -> f64 {
        let Some(step) = self.steps.get(at) else {
            return 0.0;
        };
        let under: f64 = self
            .children(at)
            .filter_map(|c| self.steps.get(c).map(|s| s.cost))
            .sum();
        (step.cost - under).max(0.0)
    }

    /// What step `at` weighs: its own time when the statement ran, else
    /// its own cost.
    fn weight(&self, at: usize) -> f64 {
        match self.kind {
            PlanKind::Analyzed => self.self_ms(at).unwrap_or(0.0),
            PlanKind::Estimated | PlanKind::Generic => self.self_cost(at),
        }
    }

    /// Each step's share of the whole, from 0 to 1, in step order: by
    /// its own time when the statement ran, else by its own cost.
    #[must_use]
    pub fn shares(&self) -> Vec<f64> {
        let weights: Vec<f64> = (0..self.steps.len()).map(|i| self.weight(i)).collect();
        let whole: f64 = weights.iter().sum();
        weights
            .into_iter()
            .map(|w| if whole > 0.0 { w / whole } else { 0.0 })
            .collect()
    }

    /// The step that weighs most, if any weighs anything.
    #[must_use]
    pub fn worst(&self) -> Option<usize> {
        (0..self.steps.len())
            .map(|i| (i, self.weight(i)))
            .filter(|(_, w)| *w > 0.0)
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }

    /// Whether the planner misjudged step `at`'s rows by more than ten
    /// times either way: the likeliest reason for a bad plan.
    #[must_use]
    pub fn misjudged(&self, at: usize) -> bool {
        let Some(step) = self.steps.get(at) else {
            return false;
        };
        let Some(actual) = step.actual.filter(|a| a.loops > 0.0) else {
            return false;
        };
        // One row either way is no misjudgement worth a mark.
        let Some(rows) = actual.rows else {
            return false;
        };
        let (expected, got) = (step.estimated_rows.max(1.0), rows.max(1.0));
        got / expected > MISJUDGED || expected / got > MISJUDGED
    }

    /// Rows the plan's leaves read, and rows the statement returned:
    /// "131 M read for 38 kept". `None` unless the statement ran; what it
    /// kept, only where the engine says.
    #[must_use]
    pub fn read_and_kept(&self) -> Option<(f64, Option<f64>)> {
        let kept = self.steps.first()?.actual?.all_rows();
        let read = (0..self.steps.len())
            .filter(|i| self.children(*i).next().is_none())
            .filter_map(|i| self.steps.get(i)?.actual?.all_rows())
            .sum();
        Some((read, kept))
    }

    /// Pages touched by the whole run: the root's, which count its steps'.
    #[must_use]
    pub fn buffers(&self) -> Option<Buffers> {
        self.steps.first()?.buffers
    }
}

#[cfg(test)]
mod tests {
    use super::{Actual, Plain, Plan, PlanKind, Step};

    fn step(depth: usize, operation: &str, cost: f64, actual: Option<(f64, f64, f64)>) -> Step {
        Step {
            depth,
            plain: Plain {
                does: operation.into(),
                doing: format!("the {operation}").into(),
                how: None,
            },
            operation: operation.into(),
            target: None,
            details: Vec::new(),
            cost,
            estimated_rows: 10.0,
            actual: actual.map(|(rows, loops, total_ms)| Actual {
                rows: Some(rows),
                loops,
                total_ms,
                processes: 1.0,
            }),
            buffers: None,
        }
    }

    /// Limit → Hash Join → (Seq Scan, Hash → Index Scan): the board's
    /// slow order history.
    fn slow() -> Plan {
        Plan {
            kind: PlanKind::Analyzed,
            steps: vec![
                step(0, "Limit", 100.0, Some((20.0, 1.0, 2840.0))),
                step(1, "Hash Join", 99.0, Some((38.0, 1.0, 2839.9))),
                step(2, "Seq Scan", 90.0, Some((131e6, 1.0, 2641.1))),
                step(2, "Hash", 2.0, Some((14.0, 1.0, 0.09))),
                step(3, "Index Scan", 2.0, Some((14.0, 1.0, 0.08))),
            ],
            planning_ms: Some(0.4),
            execution_ms: Some(2840.0),
            writes: false,
        }
    }

    #[test]
    fn children_are_the_steps_one_level_under() {
        let plan = slow();
        assert_eq!(plan.children(1).collect::<Vec<_>>(), [2, 3]);
        assert_eq!(plan.children(3).collect::<Vec<_>>(), [4]);
        assert_eq!(plan.children(4).count(), 0);
    }

    #[test]
    fn a_steps_own_time_leaves_out_its_children() {
        let plan = slow();
        let join = plan.self_ms(1).unwrap();
        assert!((join - (2839.9 - 2641.1 - 0.09)).abs() < 1e-6);
        assert_eq!(plan.worst(), Some(2));
        assert!(plan.shares()[2] > 0.9);
    }

    #[test]
    fn the_headline_says_where_the_time_goes() {
        let mut plan = slow();
        assert_eq!(plan.headline(), "Most of it is the Seq Scan");
        plan.kind = PlanKind::Estimated;
        plan.steps[2].cost = 98.99;
        plan.steps[3].cost = 0.0;
        plan.steps[4].cost = 0.0;
        assert_eq!(plan.headline(), "Nearly all of it would be the Seq Scan");
        plan.steps[2].cost = 40.0;
        plan.steps[1].cost = 60.0;
        assert_eq!(plan.headline(), "No one step takes most of it");
    }

    #[test]
    fn a_plan_with_no_figures_says_what_it_reads() {
        let reads = |does: &str, how: Option<&str>| {
            let mut read = step(1, "scan", 0.0, None);
            read.estimated_rows = 0.0;
            read.plain.does = does.into();
            read.plain.how = how.map(Into::into);
            read
        };
        let mut plan = slow();
        plan.kind = PlanKind::Estimated;
        plan.steps = vec![
            reads("Give the rows", None),
            reads("Read orders", Some("every row")),
            reads("Look up c", Some("by its key")),
        ];
        assert!(!plan.is_weighed());
        assert_eq!(plan.headline(), "It goes through every row of orders");
        assert_eq!(plan.reach(), None);
        plan.steps.remove(1);
        assert_eq!(plan.headline(), "It looks up only the rows it needs");
        plan.steps.remove(1);
        assert_eq!(plan.headline(), "It reads no table");
        assert!(slow().is_weighed());
    }

    #[test]
    fn loops_multiply_rows_and_time() {
        let plan = Plan {
            kind: PlanKind::Analyzed,
            steps: vec![
                step(0, "Nested Loop", 10.0, Some((38.0, 1.0, 3.1))),
                step(1, "Index Scan", 1.0, Some((14.0, 1.0, 0.08))),
                step(1, "Index Scan", 1.0, Some((2.7, 14.0, 0.2))),
            ],
            planning_ms: None,
            execution_ms: Some(3.1),
            writes: false,
        };
        let inner = plan.self_ms(2).unwrap();
        assert!((inner - 2.8).abs() < 1e-9);
        let (read, kept) = plan.read_and_kept().unwrap();
        assert!((read - (14.0 + 2.7 * 14.0)).abs() < 1e-9);
        assert!((kept.unwrap() - 38.0).abs() < 1e-9);
    }

    #[test]
    fn loops_run_side_by_side_count_their_time_once() {
        let mut plan = slow();
        // Three processes ran the scan's three loops at once.
        if let Some(a) = plan.steps[2].actual.as_mut() {
            a.loops = 3.0;
            a.processes = 3.0;
        }
        let scan = plan.steps[2].actual.unwrap();
        assert!((scan.all_ms() - 2641.1).abs() < 1e-9);
        assert!((scan.all_rows().unwrap() - 3.0 * 131e6).abs() < 1.0);
    }

    #[test]
    fn a_plan_not_run_is_weighed_by_cost() {
        let plan = Plan {
            kind: PlanKind::Estimated,
            steps: vec![
                step(0, "Sort", 120.0, None),
                step(1, "Seq Scan", 100.0, None),
            ],
            planning_ms: None,
            execution_ms: None,
            writes: false,
        };
        assert_eq!(plan.self_ms(0), None);
        assert!((plan.self_cost(0) - 20.0).abs() < 1e-9);
        assert_eq!(plan.worst(), Some(1));
        assert_eq!(plan.read_and_kept(), None);
    }

    #[test]
    fn rows_off_by_more_than_ten_times_are_misjudged() {
        let plan = slow();
        // Expected 10, got 131 M.
        assert!(plan.misjudged(2));
        // Expected 10, got 14.
        assert!(!plan.misjudged(4));
        // Never ran: nothing to judge.
        let mut never = slow();
        if let Some(a) = never.steps[2].actual.as_mut() {
            a.loops = 0.0;
        }
        assert!(!never.misjudged(2));
    }

    #[test]
    fn an_empty_plan_has_no_worst_step() {
        let plan = Plan {
            kind: PlanKind::Estimated,
            steps: Vec::new(),
            planning_ms: None,
            execution_ms: None,
            writes: false,
        };
        assert_eq!(plan.worst(), None);
        assert_eq!(plan.shares(), [] as [f64; 0]);
    }
}
