//! The thirteen ways an answer's rows are drawn, each for one job: which of
//! them fit the rows, which one to start with, and the figures each draws.
//! Worked out from the values alone; nothing here draws.

pub mod axis;
pub mod pivot;

/// The most points along a chart.
pub const POINTS: usize = 400;
/// The most rows drawn as bars.
pub const BARS: usize = 30;
/// The most parts a share or a stack is told apart by; the rest are
/// "Other", as a fifth colour could not be told from the four.
pub const PARTS: usize = 4;
/// The most steps of a funnel.
const STEPS: usize = 12;
/// The most places along either side of a heatmap.
const CELLS: usize = 60;

/// A way to draw an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Chart {
    Columns,
    Line,
    Area,
    Figure,
    Goal,
    #[default]
    Table,
    Pivot,
    Stacked,
    Bars,
    Share,
    Heatmap,
    Scatter,
    Funnel,
}

impl Chart {
    /// Every one, in the order they are offered.
    pub const ALL: [Self; 13] = [
        Self::Columns,
        Self::Line,
        Self::Area,
        Self::Figure,
        Self::Goal,
        Self::Table,
        Self::Pivot,
        Self::Stacked,
        Self::Bars,
        Self::Share,
        Self::Heatmap,
        Self::Scatter,
        Self::Funnel,
    ];

    /// How it is kept in Sequelizer's file. Never shown, never changed.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Columns => "columns",
            Self::Line => "line",
            Self::Area => "area",
            Self::Figure => "figure",
            Self::Goal => "goal",
            Self::Table => "table",
            Self::Pivot => "pivot",
            Self::Stacked => "stacked",
            Self::Bars => "bars",
            Self::Share => "share",
            Self::Heatmap => "heatmap",
            Self::Scatter => "scatter",
            Self::Funnel => "funnel",
        }
    }

    #[must_use]
    pub fn of_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|chart| chart.key() == key)
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Columns => "Columns",
            Self::Line => "Line",
            Self::Area => "Area",
            Self::Figure => "Figure",
            Self::Goal => "Goal",
            Self::Table => "Table",
            Self::Pivot => "Pivot table",
            Self::Stacked => "Stacked columns",
            Self::Bars => "Bars",
            Self::Share => "Share",
            Self::Heatmap => "Heatmap",
            Self::Scatter => "Scatter",
            Self::Funnel => "Funnel",
        }
    }

    /// What the rows need for it, said where they don't have it.
    #[must_use]
    pub const fn needs(self) -> &'static str {
        match self {
            Self::Columns | Self::Line => "Needs a date and a number",
            Self::Area => "Needs a date and one number",
            Self::Figure | Self::Goal => "Needs a number",
            Self::Table => "",
            Self::Pivot => "Needs two things to cross, each pair once, and a number",
            Self::Stacked => "Needs a date or a name, a number, and what it is made of",
            Self::Bars => "Needs a name and a number",
            Self::Share => "Needs a few names and a number, none below zero",
            Self::Heatmap => "Needs two things to cross, and a number",
            Self::Scatter => "Needs two numbers",
            Self::Funnel => "Needs a few steps and a number",
        }
    }
}

/// What a column's values are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Holds {
    Time,
    Number,
    Words,
}

/// A row as the server wrote it, a NULL as `None`.
pub type Row = Box<[Option<Box<str>>]>;

/// Rows to be drawn, with what each column holds.
#[derive(Debug, Clone, Copy)]
pub struct Rows<'a, R> {
    columns: &'a [Box<str>],
    rows: &'a [R],
}

/// Values along a chart, one for each mark; `None` where there is none.
#[derive(Debug, Clone, PartialEq)]
pub struct Series {
    pub name: Box<str>,
    pub values: Vec<Option<f64>>,
}

/// What a chart draws.
#[derive(Debug, Clone, PartialEq)]
pub enum Plot {
    /// Marks along the bottom (or down the side), and one or more series
    /// over them: columns, lines, areas, stacks, bars, shares and funnels.
    Along {
        marks: Vec<Box<str>>,
        series: Vec<Series>,
    },
    /// The newest value, the one before it, and its way there.
    Figure {
        name: Box<str>,
        now: f64,
        before: Option<(Box<str>, f64)>,
        way: Vec<f64>,
    },
    /// Two things crossed: `values` a row of `across` for each of `down`.
    Crossed {
        across: Vec<Box<str>>,
        down: Vec<Box<str>>,
        values: Vec<Vec<Option<f64>>>,
    },
    /// Two numbers a row, and the row's name if it has one.
    Pairs {
        across: Box<str>,
        up: Box<str>,
        points: Vec<(f64, f64, Option<Box<str>>)>,
    },
    /// The rows themselves.
    Table,
    /// The rows turned ([`pivot`]), by whoever holds them.
    Turned,
}

impl<'a, R: AsRef<[Option<Box<str>>]>> Rows<'a, R> {
    #[must_use]
    pub const fn new(columns: &'a [Box<str>], rows: &'a [R]) -> Self {
        Self { columns, rows }
    }

    fn cell(&self, row: usize, column: usize) -> Option<&'a str> {
        self.rows
            .get(row)
            .and_then(|r| r.as_ref().get(column))
            .and_then(Option::as_deref)
    }

    fn values(&self, column: usize) -> impl Iterator<Item = &'a str> + '_ {
        (0..self.rows.len()).filter_map(move |row| self.cell(row, column))
    }

    /// What column `at` holds; words where every value is NULL.
    #[must_use]
    pub fn holds(&self, at: usize) -> Holds {
        if let Some(dated) = self.dated(at) {
            return dated;
        }
        if at == 0 && self.is_by_code() {
            return Holds::Words;
        }
        self.kind(at)
    }

    /// What a year, a month or a day kept as a number is, beside a figure:
    /// a name, nothing to add up. A year alone is a time; with its months
    /// beside it the two are names, crossed. `None` for any other column,
    /// and where rows repeat, as a list of records does.
    fn dated(&self, at: usize) -> Option<Holds> {
        let is_part = |at: usize| {
            let name = self.columns.get(at)?;
            let part = Part::called(name)?;
            let any = self.values(at).next().is_some();
            let all = || {
                self.values(at)
                    .all(|v| number(v).is_some_and(|v| part.has(v)))
            };
            (any && all()).then_some(part)
        };
        let part = is_part(at)?;
        let (figures, names): (Vec<usize>, Vec<usize>) = (0..self.columns.len())
            .partition(|&at| is_part(at).is_none() && self.kind(at) == Holds::Number);
        if figures.is_empty() {
            return None;
        }
        let mut told: Vec<Vec<Option<&str>>> = (0..self.rows.len())
            .map(|row| names.iter().map(|&at| self.cell(row, at)).collect())
            .collect();
        told.sort_unstable();
        if !told.is_sorted_by(|one, next| one < next) {
            return None;
        }
        let alone = names.iter().filter(|&&other| other != at).all(|&other| {
            self.kind(other) == Holds::Words
                && self
                    .columns
                    .get(other)
                    .is_none_or(|name| Part::called(name).is_none())
        });
        Some(if part == Part::Year && alone && self.varies(at) {
            Holds::Time
        } else {
            Holds::Words
        })
    }

    /// Whether column `at` says more than one thing.
    fn varies(&self, at: usize) -> bool {
        let first = self.cell(0, at);
        (1..self.rows.len()).any(|row| self.cell(row, at) != first)
    }

    /// The columns that name the rows, without those that say the same of
    /// every row, unless they all do.
    fn naming(&self) -> Vec<usize> {
        let words = self.of(Holds::Words);
        let telling: Vec<usize> = words
            .iter()
            .copied()
            .filter(|&at| self.varies(at))
            .collect();
        if telling.is_empty() { words } else { telling }
    }

    /// A few whole numbers, each once, with one figure beside them: a
    /// status and how many. The code is a name, nothing to add up.
    fn is_by_code(&self) -> bool {
        self.columns.len() == 2
            && (2..=STEPS).contains(&self.rows.len())
            && self.kind(0) == Holds::Number
            && self.kind(1) == Holds::Number
            && self.values(0).count() == self.rows.len()
            && self.values(0).all(|v| v.parse::<i64>().is_ok())
            && self
                .values(0)
                .enumerate()
                .all(|(row, code)| self.values(0).take(row).all(|before| before != code))
    }

    fn kind(&self, at: usize) -> Holds {
        let any = self.values(at).next().is_some();
        if any && self.values(at).all(|v| number(v).is_some()) {
            Holds::Number
        } else if any && self.values(at).all(timely) {
            Holds::Time
        } else {
            Holds::Words
        }
    }

    fn of(&self, wanted: Holds) -> Vec<usize> {
        (0..self.columns.len())
            .filter(|&at| self.holds(at) == wanted)
            .collect()
    }

    /// The one figure the rows hold, told apart by the rest; `None` where
    /// they hold several, or none.
    #[must_use]
    pub fn measure(&self) -> Option<Box<str>> {
        match self.of(Holds::Number).as_slice() {
            [one] => Some(self.name(*one)),
            _ => None,
        }
    }

    /// The moments the rows are of, each once, oldest first.
    #[must_use]
    pub fn times(&self) -> Vec<&'a str> {
        let at = self.of(Holds::Time).first().copied();
        let of = |at| (0..self.rows.len()).filter_map(move |row| self.cell(row, at));
        // Written year first, so the text's order is the time's.
        let mut times: Vec<&str> = at.into_iter().flat_map(of).collect();
        times.sort_unstable();
        times.dedup();
        times
    }

    /// What the rows are, where they are one figure by one thing:
    /// "Orders by country".
    #[must_use]
    pub fn names_itself(&self) -> Option<String> {
        let measure = self.measure().filter(|_| self.columns.len() == 2)?;
        let by = self.columns.iter().find(|name| **name != measure)?;
        // What the server calls a column nobody named says nothing.
        if [&*measure, by]
            .iter()
            .any(|n| matches!(*n, "count" | "?column?" | "date_trunc"))
        {
            return None;
        }
        let words = format!("{measure} by {by}").replace('_', " ");
        let mut letters = words.chars();
        let first = letters.next()?;
        Some(first.to_uppercase().chain(letters).collect())
    }

    fn name(&self, at: usize) -> Box<str> {
        self.columns.get(at).cloned().unwrap_or_default()
    }

    /// The rows in a few words: "a date and a number".
    #[must_use]
    pub fn said(&self) -> String {
        let count = |holds, one: &str, many: &str| match self.of(holds).len() {
            0 => None,
            1 => Some(one.to_owned()),
            n => Some(format!("{n} {many}")),
        };
        let parts: Vec<String> = [
            count(Holds::Time, "a date", "dates"),
            count(Holds::Words, "a name", "names"),
            count(Holds::Number, "a number", "numbers"),
        ]
        .into_iter()
        .flatten()
        .collect();
        match parts.as_slice() {
            [] => "nothing yet".to_owned(),
            [one] => one.clone(),
            [first, second] => format!("{first} and {second}"),
            [first, middle @ .., last] => {
                format!("{first}, {} and {last}", middle.join(", "))
            }
        }
    }

    /// Whether `chart` can draw these rows.
    #[must_use]
    pub fn fits(&self, chart: Chart) -> bool {
        let count = self.rows.len();
        if chart == Chart::Table {
            return true;
        }
        let (times, words) = (self.of(Holds::Time), self.of(Holds::Words));
        let numbers = self.of(Holds::Number);
        let positive = || {
            numbers
                .last()
                .is_some_and(|&at| self.values(at).filter_map(number).all(|v| v >= 0.))
        };
        match chart {
            Chart::Table => true,
            Chart::Figure | Chart::Goal => {
                !numbers.is_empty() && count > 0 && (count == 1 || !times.is_empty())
            }
            Chart::Columns | Chart::Line => {
                (2..=POINTS * PARTS).contains(&count)
                    && !times.is_empty()
                    && !numbers.is_empty()
                    && words.len() <= 1
            }
            Chart::Area => {
                (2..=POINTS).contains(&count)
                    && !times.is_empty()
                    && numbers.len() == 1
                    && words.is_empty()
                    && positive()
            }
            Chart::Stacked => {
                (2..=POINTS * PARTS).contains(&count)
                    && positive()
                    && if times.is_empty() {
                        self.parts_of_names().is_some()
                    } else {
                        words.len() == 1 && numbers.len() == 1
                            || words.is_empty() && numbers.len() >= 2
                    }
            }
            Chart::Bars => {
                (2..=BARS).contains(&count)
                    && times.is_empty()
                    && !words.is_empty()
                    && !numbers.is_empty()
            }
            Chart::Share => {
                (2..=STEPS).contains(&count)
                    && times.is_empty()
                    && !words.is_empty()
                    && !numbers.is_empty()
                    && positive()
            }
            Chart::Funnel => {
                (2..=STEPS).contains(&count)
                    && times.is_empty()
                    && words.len() == 1
                    && !numbers.is_empty()
                    && self.falls()
            }
            Chart::Pivot => self.turns(),
            Chart::Heatmap => self.crossing().is_some(),
            Chart::Scatter => count >= 3 && numbers.len() >= 2 && times.is_empty(),
        }
    }

    /// The chart these rows start with.
    #[must_use]
    pub fn pick(&self) -> Chart {
        let numbers = self.of(Holds::Number).len();
        if self.rows.len() == 1 {
            return if numbers == 1 && self.columns.len() == 1 {
                Chart::Figure
            } else {
                Chart::Table
            };
        }
        // A list of records isn't a chart, though it could be drawn as one.
        if self.columns.len() > PARTS + 1 {
            return Chart::Table;
        }
        let over_time = if self.rows.len() > 60 {
            Chart::Line
        } else {
            Chart::Columns
        };
        [
            Chart::Pivot,
            Chart::Stacked,
            over_time,
            Chart::Heatmap,
            Chart::Bars,
            Chart::Table,
        ]
        .into_iter()
        .find(|chart| match chart {
            // Several measures side by side aren't parts of one total.
            Chart::Stacked => {
                numbers == 1 && self.fits(Chart::Stacked) && (self.has_time() || self.is_mix())
            }
            // Several figures of two things crossed are read side by side.
            Chart::Pivot => numbers > 1 && self.fits(Chart::Pivot) && self.is_dense(),
            // Months of several years, each bar called only "Jan".
            Chart::Bars => self.fits(Chart::Bars) && !self.names_repeat(),
            chart => self.fits(*chart),
        })
        .unwrap_or_default()
    }

    /// What draws these rows where `chart` was picked: it, or for a single
    /// row, as a filter leaves, one bar of it; else the table.
    #[must_use]
    pub fn drawn_as(&self, chart: Chart) -> Chart {
        if self.fits(chart) {
            return chart;
        }
        let (times, words) = (self.of(Holds::Time), self.of(Holds::Words));
        // A record's own number is no measure of it.
        let measures = |at: &usize| {
            let name = self.columns.get(*at).map_or("", |name| name);
            let mut values = self.values(*at).filter_map(number);
            values.all(|value| !written_plain(name, value))
        };
        let one = matches!(&*self.of(Holds::Number), [at] if self.rows.len() == 1 && measures(at));
        match chart {
            Chart::Columns | Chart::Line | Chart::Area | Chart::Stacked
                if one && times.len() == 1 && words.len() <= 1 =>
            {
                Chart::Columns
            }
            Chart::Bars | Chart::Share if one && times.is_empty() && !words.is_empty() => {
                Chart::Bars
            }
            _ => Chart::Table,
        }
    }

    /// The figures `chart` draws, or the table where it doesn't fit.
    #[must_use]
    pub fn plot(&self, chart: Chart) -> Plot {
        match self.drawn_as(chart) {
            Chart::Table => Plot::Table,
            Chart::Pivot => Plot::Turned,
            Chart::Figure | Chart::Goal => self.figure().unwrap_or(Plot::Table),
            Chart::Heatmap => self.crossed().unwrap_or(Plot::Table),
            Chart::Scatter => self.pairs().unwrap_or(Plot::Table),
            Chart::Stacked if !self.has_time() => self.by_parts().unwrap_or(Plot::Table),
            Chart::Columns | Chart::Line | Chart::Area | Chart::Stacked => self.over_time(),
            Chart::Bars | Chart::Share | Chart::Funnel => self.by_name(chart),
        }
    }

    /// What tells the rows drawn as one mark of `plot` from the others: a
    /// column's place and its value there, for each. `part` is the series
    /// of a mark drawn in several, or how far down a crossing is. `None`
    /// where a mark isn't rows that can be told: "Other", a point without
    /// a name.
    #[must_use]
    pub fn held(&self, plot: &Plot, mark: usize, part: Option<usize>) -> Option<Held> {
        if let (Plot::Along { marks, series }, [], Some((name, part_at, _))) =
            (plot, &*self.of(Holds::Time), self.parts_of_names())
            && series.len() > 1
        {
            let mark = (name, Some(marks.get(mark)?.clone())); // kept past the chart
            let Some(part) = part else {
                return self
                    .named(mark.0, mark.1.as_deref()?)
                    .map(|held| vec![held]);
            };
            let part = self.named(part_at, &series.get(part)?.name)?;
            return Some(vec![self.named(mark.0, mark.1.as_deref()?)?, part]);
        }
        let (times, words) = (self.of(Holds::Time), self.naming());
        if times.len() > 1 || words.len() > 1 {
            return None;
        }
        let (time, word) = (times.first().copied(), words.first().copied());
        let named = |at: usize, name: &str| self.named(at, name);
        match plot {
            Plot::Along { marks, series } => {
                let mark = marks.get(mark)?;
                let Some(time) = time else {
                    return Some(vec![named(word?, mark)?]);
                };
                let part = word.zip(part).map(|(at, part)| {
                    let one = series.get(part)?;
                    named(at, &one.name)
                });
                std::iter::once(Some(named(time, mark)?))
                    .chain(part)
                    .collect()
            }
            Plot::Crossed { across, down, .. } => {
                let (across_at, down_at, _) = self.crossing()?;
                Some(vec![
                    named(across_at, across.get(mark)?)?,
                    named(down_at, down.get(part?)?)?,
                ])
            }
            Plot::Pairs { points, .. } => {
                let (.., name) = points.get(mark)?;
                Some(vec![named(word?, name.as_deref()?)?])
            }
            Plot::Figure { .. } => match time {
                Some(at) => {
                    let newest = *self.in_time(time).last()?;
                    Some(vec![(at, self.cell(newest, at).map(Box::from))])
                }
                None => Some(Vec::new()),
            },
            // Its cells are the rows' own, pressed as such.
            Plot::Table | Plot::Turned => None,
        }
    }

    /// The value column `at` has where a mark is called `name`.
    fn named(&self, at: usize, name: &str) -> Option<(usize, Option<Box<str>>)> {
        if self.values(at).any(|value| value == name) {
            return Some((at, Some(name.into())));
        }
        if name == BLANK {
            let blank = self.values(at).find(|value| value.trim().is_empty())?;
            return Some((at, Some(Box::from(blank))));
        }
        (name == EMPTY).then_some((at, None))
    }

    fn has_time(&self) -> bool {
        !self.of(Holds::Time).is_empty()
    }

    /// A figure of names, each told apart into parts: the column of the
    /// names, of the parts, and of the figure. Each pair comes once, and
    /// the figures can be stood on one another.
    fn parts_of_names(&self) -> Option<(usize, usize, usize)> {
        let (words, numbers) = (self.of(Holds::Words), self.of(Holds::Number));
        let (&[name, part], &[value]) = (&*words, &*numbers) else {
            return None;
        };
        let mut pairs: Vec<_> = (0..self.rows.len())
            .map(|row| (self.cell(row, name), self.cell(row, part)))
            .collect();
        pairs.sort_unstable();
        let once = pairs.is_sorted_by(|one, next| one < next);
        let (names, parts) = (self.called_of(name), self.called_of(part));
        (once && (2..=BARS).contains(&names.len()) && (2..self.rows.len()).contains(&parts.len()))
            .then_some((name, part, value))
    }

    /// Whether names with parts read best stood on one another: few enough
    /// of both to tell apart, and figures that add up.
    fn is_mix(&self) -> bool {
        self.parts_of_names().is_some_and(|(name, part, value)| {
            self.called_of(name).len() <= STEPS
                && self.called_of(part).len() <= PARTS + 1
                && adds_up(&self.name(value))
                // Hours of weekdays are read across, as a heatmap has them.
                && [name, part]
                    .iter()
                    .all(|at| Part::called(&self.name(*at)).is_none())
        })
    }

    /// What the rows of a column are called, each once, as they come.
    fn called_of(&self, at: usize) -> Vec<Box<str>> {
        let mut seen = std::collections::HashSet::new();
        (0..self.rows.len())
            .map(|row| called(self.cell(row, at)))
            .filter(|name| seen.insert(*name))
            .map(Box::from)
            .collect()
    }

    /// Names, the one with the most first, each stood up of its parts.
    fn by_parts(&self) -> Option<Plot> {
        let (name, part, value) = self.parts_of_names()?;
        let figure = |of: &str, part_of: &str| {
            (0..self.rows.len())
                .filter(|&row| {
                    called(self.cell(row, name)) == of && called(self.cell(row, part)) == part_of
                })
                .filter_map(|row| self.cell(row, value).and_then(number))
                .reduce(|a, b| a + b)
        };
        let parts = self.called_of(part);
        let dated = self
            .columns
            .get(name)
            .is_some_and(|name| Part::called(name).is_some());
        let mut marks: Vec<(Box<str>, f64)> = self
            .called_of(name)
            .into_iter()
            .map(|of| {
                let all = parts.iter().filter_map(|part| figure(&of, part)).sum();
                (of, all)
            })
            .collect();
        // Parts of a date keep the order they came in.
        if !dated {
            marks.sort_by(|a, b| b.1.total_cmp(&a.1));
        }
        let marks: Vec<Box<str>> = marks.into_iter().map(|(of, _)| of).collect();
        let series = parts
            .iter()
            .map(|part| Series {
                name: part.clone(), // the chart's own
                values: marks.iter().map(|of| figure(of, part)).collect(),
            })
            .collect();
        Some(Plot::Along {
            series: folded(series, false),
            marks,
        })
    }

    /// Whether half the places where two things cross have a row.
    fn is_dense(&self) -> bool {
        let pivot = self.pivot(&pivot::Turn::default(), &[]);
        pivot.is_some_and(|pivot| self.rows.len() * 2 >= pivot.heads.len() * pivot.lines.len())
    }

    /// Whether bars named by a part of a date would share their names.
    fn names_repeat(&self) -> bool {
        let called = |at: &usize| self.columns.get(*at).and_then(|name| Part::called(name));
        let words = self.of(Holds::Words);
        words.iter().any(|at| called(at).is_some())
            && self
                .naming()
                .first()
                .is_some_and(|&at| self.distinct(at).len() < self.rows.len())
    }

    /// Whether the first number falls, or holds, from row to row.
    fn falls(&self) -> bool {
        let Some(&at) = self.of(Holds::Number).first() else {
            return false;
        };
        let values: Vec<f64> = self.values(at).filter_map(number).collect();
        values.len() == self.rows.len()
            && values.iter().all(|v| *v >= 0.)
            && values.is_sorted_by(|a, b| a >= b)
    }

    /// The two columns crossed and the number at each crossing: the last
    /// number, over two others that name each row once, both of them seen
    /// more than once.
    fn crossing(&self) -> Option<(usize, usize, usize)> {
        if self.columns.len() != 3 || self.rows.len() < 4 {
            return None;
        }
        let value = (self.holds(2) == Holds::Number).then_some(2)?;
        let (across, down) = (self.distinct(0), self.distinct(1));
        let count = self.rows.len();
        let fits = across.len() < count
            && down.len() < count
            && across.len() <= CELLS
            && down.len() <= CELLS
            && count <= across.len() * down.len();
        // The longer side runs across.
        fits.then_some(if across.len() >= down.len() {
            (0, 1, value)
        } else {
            (1, 0, value)
        })
    }

    /// A column's different values, in the order they come; numbers and
    /// times from the least.
    fn distinct(&self, at: usize) -> Vec<Box<str>> {
        let mut seen = std::collections::HashSet::new();
        let found: Vec<&str> = self
            .values(at)
            .filter(|value| seen.insert(*value))
            .collect();
        let sorted = match self.holds(at) {
            Holds::Words if self.dated(at).is_none() => found,
            Holds::Time => {
                let mut times = found;
                times.sort_unstable();
                times
            }
            Holds::Number | Holds::Words => {
                let mut numbers = found;
                numbers.sort_by(|a, b| {
                    number(a)
                        .unwrap_or_default()
                        .total_cmp(&number(b).unwrap_or_default())
                });
                numbers
            }
        };
        sorted.into_iter().map(Box::from).collect()
    }

    fn crossed(&self) -> Option<Plot> {
        let (across_at, down_at, value_at) = self.crossing()?;
        let (across, down) = (self.distinct(across_at), self.distinct(down_at));
        let empty = vec![vec![None; across.len()]; down.len()];
        let values = (0..self.rows.len()).fold(empty, |mut values, row| {
            let place = |names: &[Box<str>], at| {
                let said = self.cell(row, at)?;
                names.iter().position(|n| &**n == said)
            };
            if let (Some(x), Some(y)) = (place(&across, across_at), place(&down, down_at))
                && let Some(slot) = values.get_mut(y).and_then(|line| line.get_mut(x))
            {
                *slot = self.cell(row, value_at).and_then(number);
            }
            values
        });
        Some(Plot::Crossed {
            across,
            down,
            values,
        })
    }

    fn pairs(&self) -> Option<Plot> {
        let numbers = self.of(Holds::Number);
        let (&x, &y) = (numbers.first()?, numbers.get(1)?);
        let named = self.of(Holds::Words).first().copied();
        let points = (0..self.rows.len())
            .take(POINTS * PARTS)
            .filter_map(|row| {
                let at = |column| self.cell(row, column).and_then(number);
                let name = named.and_then(|n| self.cell(row, n)).map(Box::from);
                Some((at(x)?, at(y)?, name))
            })
            .collect();
        Some(Plot::Pairs {
            across: self.name(x),
            up: self.name(y),
            points,
        })
    }

    /// The newest row's first number, with the one before it.
    fn figure(&self) -> Option<Plot> {
        let at = self.of(Holds::Number).first().copied()?;
        let time = self.of(Holds::Time).first().copied();
        let order = self.in_time(time);
        let way: Vec<f64> = order
            .iter()
            .filter_map(|&row| self.cell(row, at).and_then(number))
            .collect();
        let before = order
            .len()
            .checked_sub(2)
            .and_then(|i| order.get(i))
            .and_then(|&row| {
                let when = self.cell(row, time?)?;
                Some((Box::from(when), self.cell(row, at).and_then(number)?))
            });
        Some(Plot::Figure {
            name: self.name(at),
            now: way.last().copied()?,
            before,
            way,
        })
    }

    /// The rows' places, oldest first where there is a time.
    fn in_time(&self, time: Option<usize>) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.rows.len()).collect();
        if let Some(at) = time {
            // Written year first, so the text's order is the time's.
            order.sort_by_key(|&row| self.cell(row, at));
        }
        order
    }

    /// Numbers over time: a series for each number, or for each name where
    /// the rows say what each is of.
    fn over_time(&self) -> Plot {
        let Some(&time) = self.of(Holds::Time).first() else {
            return Plot::Table;
        };
        let numbers = self.of(Holds::Number);
        let marks = self.distinct(time);
        let mark_of = |row| {
            let when = self.cell(row, time)?;
            marks.binary_search_by(|m| (**m).cmp(when)).ok()
        };
        let filled = |rows: &dyn Fn(usize) -> bool, column: usize| {
            (0..self.rows.len()).filter(|&row| rows(row)).fold(
                vec![None; marks.len()],
                |mut values, row| {
                    if let Some(value) = self.cell(row, column).and_then(number)
                        && let Some(slot) = mark_of(row).and_then(|at| values.get_mut(at))
                    {
                        *slot = Some(slot.unwrap_or(0.) + value);
                    }
                    values
                },
            )
        };
        let series: Vec<Series> = match (self.of(Holds::Words).first(), numbers.first()) {
            (Some(&names), Some(&value)) => self
                .distinct(names)
                .into_iter()
                .map(|name| Series {
                    values: filled(&|row| self.cell(row, names) == Some(&*name), value),
                    name: called(Some(&name)).into(),
                })
                .collect(),
            _ => numbers
                .iter()
                .map(|&at| Series {
                    name: self.name(at),
                    values: filled(&|_| true, at),
                })
                .collect(),
        };
        Plot::Along {
            series: folded(series, self.of(Holds::Words).is_empty()),
            marks,
        }
    }

    /// The first number of each named row: the largest first, but for a
    /// funnel, whose steps keep their order, and parts of a date.
    fn by_name(&self, chart: Chart) -> Plot {
        let (Some(&name), Some(&value)) = (self.naming().first(), self.of(Holds::Number).first())
        else {
            return Plot::Table;
        };
        let part = self.columns.get(name).and_then(|name| Part::called(name));
        let read: Vec<(Box<str>, f64)> = (0..self.rows.len())
            .map(|row| {
                (
                    called(self.cell(row, name)).into(),
                    self.cell(row, value).and_then(number).unwrap_or(0.),
                )
            })
            .collect();
        let ordered = if chart == Chart::Funnel {
            read
        } else if chart == Chart::Bars && part.is_some() {
            // Months go in their own order: by number, or as they came.
            let mut dated = read;
            dated.sort_by(|(a, _), (b, _)| {
                let place = |name| number(name).unwrap_or_default();
                place(a).total_cmp(&place(b))
            });
            dated
        } else {
            let mut sorted = read;
            sorted.sort_by(|a, b| b.1.total_cmp(&a.1));
            sorted
        };
        let shown = if chart == Chart::Share && ordered.len() > PARTS + 1 {
            let rest = ordered.iter().skip(PARTS).map(|(_, v)| v).sum();
            ordered
                .into_iter()
                .take(PARTS)
                .chain([(OTHER.into(), rest)])
                .collect()
        } else {
            ordered
        };
        let (marks, values) = shown.into_iter().map(|(n, v)| (n, Some(v))).unzip();
        Plot::Along {
            marks,
            series: vec![Series {
                name: self.name(value),
                values,
            }],
        }
    }
}

/// What tells some rows from the rest: a column's place, and the value
/// there (`None` for NULL), for each that does.
pub type Held = Vec<(usize, Option<Box<str>>)>;

/// What a row whose name is NULL is called.
const EMPTY: &str = "(empty)";
/// What one whose name is there but holds nothing is called: never a mark
/// with no name beside it.
const BLANK: &str = "(blank)";

/// A row's name as it is drawn.
#[must_use]
pub fn called(name: Option<&str>) -> &str {
    match name {
        None => EMPTY,
        Some(name) if name.trim().is_empty() => BLANK,
        Some(name) => name,
    }
}
/// What the parts past the first few are called together.
pub const OTHER: &str = "Other";

/// The series told apart by colour: all of them where there are few, else
/// the largest and the rest as one. Several measures are never added up:
/// the first few are kept as they are.
fn folded(series: Vec<Series>, measures: bool) -> Vec<Series> {
    if measures {
        return series.into_iter().take(PARTS).collect();
    }
    let total = |s: &Series| s.values.iter().flatten().sum::<f64>();
    let mut ranked = series;
    ranked.sort_by(|a, b| total(b).total_cmp(&total(a)));
    if ranked.len() <= PARTS {
        return ranked;
    }
    let rest = ranked.split_off(PARTS);
    let marks = rest.first().map_or(0, |s| s.values.len());
    let values = (0..marks)
        .map(|at| {
            rest.iter()
                .filter_map(|s| s.values.get(at).copied().flatten())
                .reduce(|a, b| a + b)
        })
        .collect();
    ranked.push(Series {
        name: OTHER.into(),
        values,
    });
    ranked
}

/// How a chart is drawn beyond its kind, as the person set it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Look {
    pub chart: Chart,
    /// Values over this stand out; where none is set, those far from the
    /// rest do.
    pub stands_above: Option<f64>,
    /// A line drawn at a value with a word for it; for a goal, the goal.
    pub line: Option<(f64, Box<str>)>,
    /// The period before is drawn behind.
    pub before: bool,
    /// How a pivot table is turned.
    pub turn: pivot::Turn,
}

impl Look {
    #[must_use]
    pub fn of(chart: Chart) -> Self {
        Self {
            chart,
            ..Self::default()
        }
    }

    /// The chart and the value of its line, as a model writes them and a
    /// conversation keeps them: `line`, `goal 500, target`.
    #[must_use]
    pub fn written(&self) -> String {
        let key = self.chart.key();
        match &self.line {
            None => key.to_owned(),
            Some((at, word)) if word.is_empty() => format!("{key} {at}"),
            Some((at, word)) => format!("{key} {at}, {word}"),
        }
    }

    /// Reads what [`Look::written`] wrote, or a chart as people call it;
    /// `None` for none of ours.
    #[must_use]
    pub fn read(text: &str) -> Option<Self> {
        let text = text.trim().to_lowercase();
        let (word, rest) = text
            .split_once(|c: char| !c.is_alphanumeric())
            .unwrap_or((&text, ""));
        let chart = Chart::of_key(word).or(match word {
            "bar" | "ranking" => Some(Chart::Bars),
            "column" => Some(Chart::Columns),
            "lines" | "trend" => Some(Chart::Line),
            "pie" | "donut" | "doughnut" => Some(Chart::Share),
            "number" | "kpi" => Some(Chart::Figure),
            _ => None,
        })?;
        let lined = matches!(
            chart,
            Chart::Goal | Chart::Columns | Chart::Line | Chart::Area
        );
        Some(Self {
            line: lined.then(|| line_typed(rest.trim())).flatten(),
            ..Self::of(chart)
        })
    }

    /// The places of `values` that stand out.
    #[must_use]
    pub fn standing_out(&self, values: &[Option<f64>]) -> Vec<usize> {
        match self.stands_above {
            Some(above) => values
                .iter()
                .enumerate()
                .filter(|(_, v)| v.is_some_and(|v| v > above))
                .map(|(at, _)| at)
                .collect(),
            None => unusual(values),
        }
    }

    /// Of the places that stand out by being far from the rest, the one
    /// farthest from it, and whether it is above.
    #[must_use]
    pub fn farthest(&self, values: &[Option<f64>]) -> Option<(usize, bool)> {
        if self.stands_above.is_some() {
            return None;
        }
        let known: Vec<f64> = values.iter().flatten().copied().collect();
        let middle = median(&known);
        unusual(values)
            .into_iter()
            .filter_map(|at| Some((at, values.get(at).copied()?? - middle)))
            .max_by(|(_, a), (_, b)| a.abs().total_cmp(&b.abs()))
            .map(|(at, apart)| (at, apart > 0.))
    }
}

/// The line typed as `60, usual` (or `60`): a value and its word.
#[must_use]
pub fn line_typed(text: &str) -> Option<(f64, Box<str>)> {
    let (value, word) = text
        .split_once(|c: char| c == ',' || c.is_whitespace())
        .unwrap_or((text, ""));
    let word = word.trim_matches(|c: char| c.is_whitespace() || "\"“”'‘’,".contains(c));
    Some((number(value)?, word.into()))
}

/// Whether adding up a measure called `name` says something: not for an
/// average, a rate or a share.
#[must_use]
pub fn adds_up(name: &str) -> bool {
    const NOT_ADDED: &[&str] = &[
        "avg",
        "average",
        "mean",
        "median",
        "rate",
        "ratio",
        "pct",
        "percent",
        "share",
        "min",
        "max",
        "unique",
        "distinct",
        "different",
        "smallest",
        "largest",
    ];
    let lower = name.to_ascii_lowercase();
    !lower
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| NOT_ADDED.contains(&word))
}

/// The fewest points before any is called unusual.
const UNUSUAL_FROM: usize = 6;
/// How far from the median, in scaled deviations, a point is unusual.
const UNUSUAL_AT: f64 = 3.5;
/// One in so many points is the most that can be unusual.
const MANY: usize = 4;

/// Points far from the median (by the median absolute deviation, so one
/// spike doesn't hide another). The last is never called unusually low:
/// its period may not be over. Where many are, as every weekend is over
/// days, it is how the values go: none stands out.
fn unusual(values: &[Option<f64>]) -> Vec<usize> {
    let known: Vec<f64> = values.iter().flatten().copied().collect();
    if known.len() < UNUSUAL_FROM {
        return Vec::new();
    }
    let middle = median(&known);
    let apart: Vec<f64> = known.iter().map(|v| (v - middle).abs()).collect();
    let scale = median(&apart) * 1.4826;
    if scale <= f64::EPSILON {
        return Vec::new();
    }
    let last = values.len() - 1;
    let far: Vec<usize> = values
        .iter()
        .enumerate()
        .filter_map(|(at, v)| Some((at, (*v)?)))
        .filter(|&(at, v)| (v - middle).abs() / scale > UNUSUAL_AT && !(at == last && v < middle))
        .map(|(at, _)| at)
        .collect();
    if far.len() * MANY > known.len() {
        return Vec::new();
    }
    far
}

fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let half = sorted.len() / 2;
    let high = sorted.get(half).copied().unwrap_or(0.);
    if sorted.len().is_multiple_of(2) {
        let low = half.checked_sub(1).and_then(|at| sorted.get(at));
        low.map_or(high, |low| f64::midpoint(*low, high))
    } else {
        high
    }
}

/// A part of a date, kept as a number of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Year,
    Quarter,
    Month,
    Week,
    Day,
    Hour,
}

impl Part {
    /// The part a column's name says it is: `year`, `order_month`. Never
    /// `flights_per_year` or `sold_this_month`, which count something.
    fn called(name: &str) -> Option<Self> {
        const COUNTED: &[&str] = &["per", "this", "last", "each", "every", "in", "by", "a"];
        let lower = name.to_ascii_lowercase();
        let mut words = lower.split(|c: char| !c.is_alphanumeric()).rev();
        let last = match words.next()? {
            "name" | "number" | "num" | "no" => words.next()?,
            last => last,
        };
        let part = match last {
            "year" | "yr" => Self::Year,
            "quarter" | "qtr" => Self::Quarter,
            "month" => Self::Month,
            "week" => Self::Week,
            "day" | "weekday" | "dow" => Self::Day,
            "hour" => Self::Hour,
            _ => return None,
        };
        (!words.any(|word| COUNTED.contains(&word))).then_some(part)
    }

    /// Whether `value` can be this part of a date.
    fn has(self, value: f64) -> bool {
        let within = match self {
            Self::Year => 1000. ..=2999.,
            Self::Quarter => 1. ..=4.,
            Self::Month => 1. ..=12.,
            Self::Week => 1. ..=53.,
            Self::Day => 0. ..=31.,
            Self::Hour => 0. ..=24.,
        };
        value.fract() == 0. && within.contains(&value)
    }
}

/// Whether `value`, of a column called `name`, is written without commas:
/// a year, a key or a code is read as it is, and never as an amount.
#[must_use]
pub fn written_plain(name: &str, value: f64) -> bool {
    let lower = name.to_ascii_lowercase();
    let last = lower.rsplit(|c: char| !c.is_alphanumeric()).next();
    value.fract() == 0.
        && (Part::called(name).is_some_and(|part| part.has(value))
            || last.is_some_and(|last| {
                matches!(
                    last,
                    "id" | "ids"
                        | "oid"
                        | "code"
                        | "zip"
                        | "zipcode"
                        | "postcode"
                        | "pin"
                        | "no"
                        | "nr"
                        | "number"
                        | "phone"
                        | "mobile"
                        | "sku"
                        | "key"
                        | "epoch"
                )
            }))
}

/// A number as the server writes one.
#[must_use]
pub fn number(text: &str) -> Option<f64> {
    text.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Whether `text` starts like a date: `2026-11`, `2026-11-03`, or a
/// timestamp.
fn timely(text: &str) -> bool {
    let digits = |range| {
        text.as_bytes()
            .get(range)
            .is_some_and(|part: &[u8]| part.iter().all(u8::is_ascii_digit))
    };
    digits(0..4) && text.as_bytes().get(4) == Some(&b'-') && digits(5..7)
}

#[cfg(test)]
#[path = "chart/tests.rs"]
mod tests;
