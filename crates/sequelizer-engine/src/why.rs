//! Why a figure changed, from what it was in two stretches of time, whole
//! and told apart each way its rows can be: which way says the most, and
//! how much of the change each value made. Arithmetic alone: it says where
//! a change is, never what caused it.

/// A value read on both sides: the figure, and how many rows it weighs.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    pub figure: Option<f64>,
    pub weight: f64,
}

/// One value of one way, as it was read.
#[derive(Debug, Clone, PartialEq)]
pub struct Read {
    /// 0 is the whole.
    pub way: usize,
    pub value: Option<Box<str>>,
    pub called: Option<Box<str>>,
    pub now: Point,
    pub before: Point,
    /// How many values its way has.
    pub many: u64,
}

/// How the parts make the whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Adds {
    /// A sum or a count: the parts add up to it.
    Up,
    /// An average or a rate, of as many as each part weighs.
    Weighed,
    /// Neither (a median, how many different ones): each part's own change
    /// is said, and nothing is made of it.
    No,
}

/// One value's part in the change.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub value: Option<Box<str>>,
    pub called: Option<Box<str>>,
    pub now: Option<f64>,
    pub before: Option<f64>,
    /// How much of the change it made, in the figure's own unit; its own
    /// change where parts don't add up.
    pub made: f64,
    /// Of `made`, what came of there being more or fewer of it, where the
    /// figure is weighed.
    pub mix: f64,
}

impl Part {
    /// What it is called, else its value; `None` for rows without one.
    #[must_use]
    pub fn said(&self) -> Option<&str> {
        self.called.as_deref().or(self.value.as_deref())
    }
}

/// The change told apart one way.
#[derive(Debug, Clone, PartialEq)]
pub struct Split {
    /// Its place among the ways asked for, from 0.
    pub way: usize,
    /// Those that made the most of it first.
    pub parts: Vec<Part>,
    /// What the values not read made.
    pub rest: Option<f64>,
    /// How far it is from every part having changed alike: 0 to 1.
    pub telling: f64,
    /// How much of the rows its values read hold: 0 to 1.
    pub covered: f64,
}

/// A change, looked into.
#[derive(Debug, Clone, PartialEq)]
pub struct Why {
    pub now: Option<f64>,
    pub before: Option<f64>,
    pub adds: Adds,
    /// The most telling first.
    pub splits: Vec<Split>,
}

/// Below this, every part changed much as the whole did.
const ALIKE: f64 = 0.15;
/// How far from the whole its parts may come and still make it.
const OFF: f64 = 0.005;
/// How much of the rows the values read of a way should hold.
const READ: f64 = 0.3;

impl Why {
    /// The whole change.
    #[must_use]
    pub fn change(&self) -> Option<f64> {
        Some(self.now? - self.before?)
    }

    /// The change of what it was before, in percent; none where there was
    /// nothing, or it went from one side of nought to the other.
    #[must_use]
    pub fn percent(&self) -> Option<f64> {
        let before = self.before.filter(|before| *before != 0.)?;
        self.now
            .filter(|now| *now == 0. || (*now > 0.) == (before > 0.))?;
        Some(self.change()? / before.abs() * 100.)
    }

    /// No way of telling the rows apart says more than another: it changed
    /// alike everywhere.
    #[must_use]
    pub fn is_alike(&self) -> bool {
        self.adds != Adds::No
            && self
                .splits
                .first()
                .is_none_or(|split| split.telling < ALIKE)
    }

    /// Looks into what was read. `sums` is whether the figure is a sum or
    /// a count.
    #[must_use]
    pub fn of(rows: Vec<Read>, sums: bool) -> Option<Self> {
        let whole = rows.iter().find(|row| row.way == 0)?;
        let (now, before) = (whole.now, whole.before);
        let ways = rows.iter().map(|row| row.way).max().unwrap_or(0);
        let mut by_way: Vec<Vec<Read>> = vec![Vec::new(); ways];
        for row in rows {
            if let Some(way) = row.way.checked_sub(1).and_then(|at| by_way.get_mut(at)) {
                way.push(row);
            }
        }
        // An average of its parts, wherever they were all read, or nothing
        // can be made of them.
        let weighed =
            by_way.iter().filter(|rows| is_whole(rows)).all(|rows| {
                makes(rows, now, |row| row.now) && makes(rows, before, |row| row.before)
            }) && by_way.iter().any(|rows| is_whole(rows));
        let adds = match (sums, weighed) {
            (true, _) => Adds::Up,
            (false, true) => Adds::Weighed,
            (false, false) => Adds::No,
        };
        let mut splits: Vec<Split> = by_way
            .into_iter()
            .enumerate()
            .filter(|(_, rows)| tells(rows))
            .map(|(way, rows)| split(way, rows, (now, before), adds))
            .collect();
        // One whose values were mostly not read says little, beside others.
        if splits.iter().any(|split| split.covered >= READ) {
            splits.retain(|split| split.covered >= READ);
        }
        splits.sort_by(|a, b| b.telling.total_cmp(&a.telling));
        Some(Self {
            now: now.figure,
            before: before.figure,
            adds,
            splits,
        })
    }
}

/// Every value of the way was read.
fn is_whole(rows: &[Read]) -> bool {
    rows.first()
        .is_some_and(|row| usize::try_from(row.many).is_ok_and(|many| many == rows.len()))
}

/// The weighed average of `rows` on one side is `whole`'s figure.
fn makes(rows: &[Read], whole: Point, side: impl Fn(&Read) -> Point) -> bool {
    let Some(figure) = whole.figure else {
        return whole.weight == 0.;
    };
    let points = rows.iter().map(side);
    let (sum, weight) = points.fold((0., 0.), |(sum, weight), point| match point.figure {
        Some(figure) => (figure.mul_add(point.weight, sum), weight + point.weight),
        None => (sum, weight),
    });
    // Rounded by the query itself, it may be out by a last place.
    let near = (figure.abs() * OFF).max(0.051);
    weight > 0. && (sum / weight - figure).abs() <= near && (weight - whole.weight).abs() < 1.
}

/// Whether the way says anything: more than one value, some of them on
/// both sides. One whose values are all of one side is another name for
/// the time itself.
fn tells(rows: &[Read]) -> bool {
    let both = |row: &Read| row.now.weight > 0. && row.before.weight > 0.;
    let sides =
        rows.iter().any(|row| row.now.weight > 0.) && rows.iter().any(|row| row.before.weight > 0.);
    rows.len() > 1 && (!sides || rows.iter().any(both))
}

fn split(way: usize, rows: Vec<Read>, (now, before): (Point, Point), adds: Adds) -> Split {
    let change = now.figure.unwrap_or(0.) - before.figure.unwrap_or(0.);
    let share = |weight: f64, whole: f64| if whole > 0. { weight / whole } else { 0. };
    let all = is_whole(&rows);
    let read = rows
        .iter()
        .map(|row| row.now.weight + row.before.weight)
        .sum();
    let mut expected = Vec::with_capacity(rows.len());
    let mut parts: Vec<Part> = Vec::with_capacity(rows.len());
    for row in rows {
        let (n, b) = (row.now.figure, row.before.figure);
        let (made, mix, alike) = match adds {
            Adds::Up => {
                let was = b.unwrap_or(0.);
                let part = before
                    .figure
                    .map_or(0., |whole| if whole == 0. { 0. } else { was / whole });
                (n.unwrap_or(0.) - was, 0., change * part)
            }
            Adds::Weighed => {
                let (sn, sb) = (
                    share(row.now.weight, now.weight),
                    share(row.before.weight, before.weight),
                );
                // One missing on a side had no figure of its own there.
                let (own_now, own_before) = (n.or(b).unwrap_or(0.), b.or(n).unwrap_or(0.));
                let middle = f64::midpoint(now.figure.unwrap_or(0.), before.figure.unwrap_or(0.));
                let rate = (own_now - own_before) * f64::midpoint(sn, sb);
                let mix = (sn - sb) * (f64::midpoint(own_now, own_before) - middle);
                (rate + mix, mix, change * f64::midpoint(sn, sb))
            }
            Adds::No => (n.unwrap_or(0.) - b.unwrap_or(0.), 0., change),
        };
        expected.push(made - alike);
        parts.push(Part {
            value: row.value,
            called: row.called,
            now: n,
            before: b,
            made,
            mix,
        });
    }
    // Few values that say most of it say more than many that say a little.
    let moved: f64 = parts.iter().map(|part| part.made.abs()).sum();
    // Of thousands of values some always stand out: what so few of the
    // rows show counts for as much as those rows are.
    let covered = share(read, now.weight + before.weight).min(1.);
    expected.sort_by(|a, b| b.abs().total_cmp(&a.abs()));
    let off: f64 = expected.iter().take(3).map(|off| off.abs()).sum();
    let telling = if moved > 0. {
        (off / (2. * moved)).min(1.) * covered
    } else {
        0.
    };
    let made: f64 = parts.iter().map(|part| part.made).sum();
    // With the change first: what went against it stands after.
    let with = if change < 0. { -1. } else { 1. };
    parts.sort_by(|a, b| {
        let of = |part: &Part| part.made * with;
        match adds {
            Adds::No => b.made.abs().total_cmp(&a.made.abs()),
            _ => of(b).total_cmp(&of(a)),
        }
    });
    Split {
        way,
        parts,
        rest: (!all && adds != Adds::No).then_some(change - made),
        covered,
        telling: if adds == Adds::No { 0. } else { telling },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(way: usize, value: &str, now: (f64, f64), before: (f64, f64), many: u64) -> Read {
        let point = |(figure, weight): (f64, f64)| Point {
            figure: (weight > 0.).then_some(figure),
            weight,
        };
        Read {
            way,
            value: (!value.is_empty()).then(|| value.into()),
            called: None,
            now: point(now),
            before: point(before),
            many,
        }
    }

    fn counted(way: usize, value: &str, now: f64, before: f64, many: u64) -> Read {
        read(way, value, (now, now), (before, before), many)
    }

    #[test]
    fn a_fall_is_where_it_is_not_where_the_rows_are() {
        let why = Why::of(
            vec![
                counted(0, "", 800., 1000., 1),
                // Every origin fell by a fifth.
                counted(1, "JFK", 400., 500., 2),
                counted(1, "LGA", 400., 500., 2),
                // One airline fell; the largest didn't.
                counted(2, "UA", 600., 600., 3),
                counted(2, "DL", 50., 270., 3),
                counted(2, "AA", 150., 130., 3),
            ],
            true,
        )
        .unwrap();
        assert_eq!(why.adds, Adds::Up);
        assert!((why.percent().unwrap() + 20.).abs() < 1e-9);
        let first = &why.splits[0];
        assert_eq!(first.way, 1);
        let made: Vec<(&str, f64)> = first
            .parts
            .iter()
            .map(|p| (p.said().unwrap(), p.made))
            .collect();
        assert_eq!(made, [("DL", -220.), ("UA", 0.), ("AA", 20.)]);
        assert!(!why.is_alike());
        assert!(
            why.splits[1].telling < 1e-9,
            "alike everywhere says nothing"
        );
    }

    #[test]
    fn a_change_alike_everywhere_is_said_to_be() {
        let rows = vec![
            counted(0, "", 800., 1000., 1),
            counted(1, "JFK", 401., 500., 2),
            counted(1, "LGA", 399., 500., 2),
        ];
        assert!(Why::of(rows, true).unwrap().is_alike());
    }

    #[test]
    fn an_average_moves_with_its_parts_and_with_how_many_each_has() {
        // Neither airline is any later; there is more of the late one.
        let why = Why::of(
            vec![
                read(0, "", (25., 100.), (15., 100.), 1),
                read(1, "Late", (30., 75.), (30., 25.), 2),
                read(1, "Early", (10., 25.), (10., 75.), 2),
            ],
            false,
        )
        .unwrap();
        assert_eq!(why.adds, Adds::Weighed);
        let parts = &why.splits[0].parts;
        let made: f64 = parts.iter().map(|part| part.made).sum();
        assert!(
            (made - 10.).abs() < 1e-9,
            "the parts make the whole: {made}"
        );
        assert!(parts.iter().all(|part| (part.made - part.mix).abs() < 1e-9));
    }

    #[test]
    fn what_doesnt_add_up_is_never_added_up() {
        // Customers who bought twice are in both shops.
        let why = Why::of(
            vec![
                read(0, "", (90., 300.), (100., 300.), 1),
                read(1, "North", (80., 150.), (70., 150.), 2),
                read(1, "South", (60., 150.), (95., 150.), 2),
            ],
            false,
        )
        .unwrap();
        assert_eq!(why.adds, Adds::No);
        assert!(!why.is_alike());
        assert_eq!(why.splits[0].parts[0].said(), Some("South"));
        assert_eq!(why.splits[0].rest, None);
    }

    #[test]
    fn the_time_by_another_name_explains_nothing() {
        let rows = vec![
            counted(0, "", 80., 100., 1),
            counted(1, "2013-09", 80., 0., 2),
            counted(1, "2013-08", 0., 100., 2),
        ];
        assert_eq!(Why::of(rows, true).unwrap().splits, []);
    }

    #[test]
    fn a_few_of_thousands_of_values_dont_explain_it() {
        let rows = vec![
            counted(0, "", 24_900., 26_900., 1),
            counted(1, "N1", 3., 24., 4_000),
            counted(1, "N2", 30., 5., 4_000),
            counted(2, "UA", 4_000., 5_000., 2),
            counted(2, "AA", 20_900., 21_900., 2),
        ];
        let why = Why::of(rows, true).unwrap();
        assert_eq!(why.splits[0].way, 1, "the airline, not two tails");
        assert_eq!(why.splits.len(), 1);
    }

    #[test]
    fn what_was_not_read_is_the_rest_of_it() {
        let rows = vec![
            counted(0, "", 800., 1000., 1),
            counted(1, "a", 300., 400., 500),
            counted(1, "b", 300., 350., 500),
        ];
        let why = Why::of(rows, true).unwrap();
        assert_eq!(why.splits[0].rest, Some(-50.));
        // Nothing before: there is no percent of nothing.
        let rows = vec![counted(0, "", 5., 0., 1), counted(1, "a", 5., 0., 1)];
        assert_eq!(Why::of(rows, true).unwrap().percent(), None);
    }
}
