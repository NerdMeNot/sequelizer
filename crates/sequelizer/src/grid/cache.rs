//! Which pages of a result are held, and which to fetch next.
//!
//! The grid keeps a few pages around what is on screen, within a byte
//! budget; scrolling far away and back costs a fetch, never unbounded
//! memory. Pages on screen are never evicted.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use sequelizer_engine::result::{Cell, Page};

/// Rows per page: a screenful or two, so a jump costs one round trip.
pub const PAGE_ROWS: u32 = 256;
/// Bytes of cell text and bookkeeping held at most, beyond the visible pages.
pub const BUDGET: usize = 16 * 1024 * 1024;

#[derive(Debug)]
pub struct Pages {
    by_index: BTreeMap<u64, Page>,
    pending: BTreeSet<u64>,
    /// Rows in the result, once the end has been seen.
    len: Option<u64>,
    /// A page starting here came back empty while the one before it was
    /// not held: the rows end before it, somewhere. (A far jump past the
    /// end of a table read by key, from an estimate that was too high.)
    past: Option<u64>,
    /// No more pages will come: the cursor was released or closed.
    stopped: bool,
    budget: usize,
    /// Every row, in another order than it was read: which column's, and
    /// each one's own place. Only while all of them are held.
    order: Option<(Sorted, Box<[u64]>)>,
}

/// The column rows held here are in the order of, and which way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sorted {
    pub column: usize,
    pub descending: bool,
}

/// The most rows put in order here: more would hold up the window.
const SORTS: u64 = 50_000;

/// A value as it is put in order: numbers by what they come to, words
/// whatever their case. One that isn't there is after all others.
fn weighed(value: Cell<'_>, numeric: bool) -> (bool, f64, String) {
    match value {
        Cell::Null => (true, 0.0, String::new()),
        Cell::Text { text, .. } if numeric => {
            (false, text.parse().unwrap_or(f64::NAN), text.to_owned())
        }
        // The order's own: letters' case is left out of it.
        Cell::Text { text, .. } => (false, 0.0, text.to_lowercase()),
    }
}

const fn page_of(row: u64) -> u64 {
    row / PAGE_ROWS as u64
}

/// The pages covering `rows`, one page beyond at each end.
fn wanted(rows: &Range<u64>) -> Range<u64> {
    page_of(rows.start).saturating_sub(1)..page_of(rows.end.saturating_sub(1)) + 2
}

impl Pages {
    /// Starts with the first page, read together with the query.
    pub fn new(first: Page, len: Option<u64>) -> Self {
        Self::with_budget(first, len, BUDGET)
    }

    pub fn with_budget(first: Page, len: Option<u64>, budget: usize) -> Self {
        let mut pages = BTreeMap::new();
        pages.insert(0, first);
        Self {
            by_index: pages,
            pending: BTreeSet::new(),
            len,
            past: None,
            stopped: false,
            budget,
            order: None,
        }
    }

    /// The page holding `row`, and the row's index within it.
    pub fn row(&self, row: u64) -> Option<(&Page, usize)> {
        let row = match &self.order {
            Some((_, places)) => *places.get(usize::try_from(row).ok()?)?,
            None => row,
        };
        self.as_read(row)
    }

    /// The same, by the row's place as it was read.
    fn as_read(&self, row: u64) -> Option<(&Page, usize)> {
        let page = self.by_index.get(&page_of(row))?;
        let within = usize::try_from(row.checked_sub(page.start)?).ok()?;
        (within < page.rows()).then_some((page, within))
    }

    /// The order the rows are in, if not the one they were read in.
    pub fn sorted(&self) -> Option<Sorted> {
        self.order.as_ref().map(|(sorted, _)| *sorted)
    }

    /// Puts the rows in the order of a column, or back as they were read.
    /// False, and nothing done, unless every one of them is held.
    pub fn sort(&mut self, by: Option<(Sorted, bool)>) -> bool {
        let Some((sorted, numeric)) = by else {
            self.order = None;
            return true;
        };
        let Some(len) = self.len.filter(|len| *len <= SORTS) else {
            return false;
        };
        let weigh = |row| {
            let (page, within) = self.as_read(row)?;
            Some((row, weighed(page.cell(within, sorted.column)?, numeric)))
        };
        let Some(mut rows) = (0..len).map(weigh).collect::<Option<Vec<_>>>() else {
            return false;
        };
        rows.sort_by(|(_, a), (_, b)| {
            // What isn't there stays last, either way; the same stay as read.
            a.0.cmp(&b.0).then_with(|| {
                let way = a.1.total_cmp(&b.1).then_with(|| a.2.cmp(&b.2));
                if sorted.descending {
                    way.reverse()
                } else {
                    way
                }
            })
        });
        self.order = Some((sorted, rows.into_iter().map(|(row, _)| row).collect()));
        true
    }

    /// Rows in the result if known, otherwise how far it is known to go:
    /// the furthest page held, plus one page while more can be fetched, so
    /// the scrollbar keeps room to go on.
    pub fn extent(&self) -> u64 {
        let room = if self.stopped {
            0
        } else {
            u64::from(PAGE_ROWS)
        };
        self.len.unwrap_or_else(|| self.furthest() + room)
    }

    /// One past the last row held.
    pub fn furthest(&self) -> u64 {
        self.by_index
            .values()
            .map(|p| p.start + u64::try_from(p.rows()).unwrap_or(0))
            .max()
            .unwrap_or(0)
    }

    /// Nothing more will be fetched: the result ends at what is held.
    pub const fn stop(&mut self) {
        self.stopped = true;
    }

    pub const fn len(&self) -> Option<u64> {
        self.len
    }

    /// Where the rows are known to have ended by, when not exactly.
    pub const fn past(&self) -> Option<u64> {
        self.past
    }

    pub const fn set_len(&mut self, len: u64) {
        self.len = Some(len);
    }

    /// The next page to fetch for `visible` rows: on screen first, then the
    /// neighbours. `None` when everything wanted is held or on its way.
    pub fn next(&self, visible: &Range<u64>) -> Option<u64> {
        if self.stopped {
            return None;
        }
        let last_page = self.len.map(|len| page_of(len.saturating_sub(1)));
        let range = wanted(visible);
        let on_screen = page_of(visible.start)..=page_of(visible.end.saturating_sub(1));
        on_screen
            .chain(range)
            .filter(|i| last_page.is_none_or(|last| *i <= last))
            .filter(|i| self.past.is_none_or(|past| i * u64::from(PAGE_ROWS) < past))
            .find(|i| !self.by_index.contains_key(i) && !self.pending.contains(i))
    }

    /// Whether page `index` is held or on its way, or is next to one that
    /// is: scrolling reaches it a page at a time, so it is fetched at once.
    /// A page that is not near anything is a far jump.
    pub fn is_near(&self, index: u64) -> bool {
        let around = index.saturating_sub(1)..=index.saturating_add(1);
        self.by_index.range(around.clone()).next().is_some()
            || self.pending.range(around).next().is_some()
    }

    /// Row and count to ask the server for, for page `index`.
    pub const fn request(index: u64) -> (u64, u32) {
        (index * PAGE_ROWS as u64, PAGE_ROWS)
    }

    pub fn begin(&mut self, index: u64) {
        self.pending.insert(index);
    }

    pub fn failed(&mut self, index: u64) {
        self.pending.remove(&index);
    }

    /// Stores a fetched page. A short page marks the end. Then pages far
    /// from `visible` go until the rest fits the budget.
    pub fn insert(&mut self, index: u64, page: Page, visible: &Range<u64>) {
        self.pending.remove(&index);
        let before = index
            .checked_sub(1)
            .is_none_or(|i| self.by_index.contains_key(&i));
        if page.rows() == 0 && !before {
            // Rows end before this page, but where isn't known yet.
            self.past = Some(self.past.map_or(page.start, |p| p.min(page.start)));
            return;
        }
        if page.rows() < PAGE_ROWS as usize {
            self.len = Some(page.start + u64::try_from(page.rows()).unwrap_or(0));
        }
        self.by_index.insert(index, page);
        self.evict(visible);
    }

    /// Bytes held now.
    pub fn weight(&self) -> usize {
        self.by_index.values().map(Page::weight).sum()
    }

    pub fn held(&self) -> usize {
        self.by_index.len()
    }

    fn evict(&mut self, visible: &Range<u64>) {
        let keep = wanted(visible);
        let centre = page_of(visible.start);
        while self.weight() > self.budget {
            let furthest = self
                .by_index
                .keys()
                .copied()
                .filter(|i| !keep.contains(i))
                .max_by_key(|i| i.abs_diff(centre));
            match furthest {
                Some(index) => {
                    self.by_index.remove(&index);
                }
                // Only wanted pages left: they stay, whatever they weigh.
                None => break,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::result::{Cell, Page};

    use super::{PAGE_ROWS, Pages, Sorted};

    /// Rows all held are put in order here: numbers by what they come to,
    /// words whatever their case, NULL last both ways, the same as they
    /// were read. One not held, and there is no order.
    #[test]
    fn rows_all_held_are_put_in_order() {
        let read = |pages: &Pages, column| -> String {
            let cell = |row| match pages.row(row)?.0.cell(pages.row(row)?.1, column)? {
                Cell::Text { text, .. } => Some(text.to_owned()),
                Cell::Null => Some("-".to_owned()),
            };
            let all: Vec<String> = (0..pages.len().unwrap()).filter_map(cell).collect();
            all.join(" ")
        };
        let cells = [
            [Some("9"), Some("b")],
            [None, Some("C")],
            [Some("100"), None],
            [Some("-2.5"), Some("a")],
            [Some("9"), Some("B")],
        ];
        let page = Page::from_cells(0, 2, cells.into_iter().flatten()).unwrap();
        let mut pages = Pages::new(page, Some(5));
        let by = |column, descending| Sorted { column, descending };
        assert!(pages.sort(Some((by(0, false), true))));
        assert_eq!(read(&pages, 0), "-2.5 9 9 100 -");
        assert_eq!(read(&pages, 1), "a b B - C");
        assert!(pages.sort(Some((by(0, true), true))));
        assert_eq!(read(&pages, 0), "100 9 9 -2.5 -");
        assert!(pages.sort(Some((by(1, false), false))));
        assert_eq!(read(&pages, 1), "a b B C -");
        assert!(pages.sort(None));
        assert_eq!(read(&pages, 0), "9 - 100 -2.5 9", "as they were read");

        let mut more = Pages::new(self::page(0, PAGE_ROWS as usize), None);
        assert!(!more.sort(Some((by(0, false), true))), "not all of them");
        more.set_len(1_000);
        assert!(
            !more.sort(Some((by(0, false), true))),
            "nor known, but held"
        );
        assert_eq!(more.sorted(), None);
    }

    /// A page of `rows` rows of one cell each, starting at page `index`.
    fn page(index: u64, rows: usize) -> Page {
        Page::from_cells(
            index * u64::from(PAGE_ROWS),
            1,
            (0..rows).map(|_| Some("abcdefgh")),
        )
        .unwrap()
    }

    #[test]
    fn a_page_far_from_any_held_is_a_far_jump() {
        let mut pages = Pages::new(page(0, PAGE_ROWS as usize), None);
        assert!(pages.is_near(0));
        assert!(pages.is_near(1));
        assert!(!pages.is_near(2));
        assert!(!pages.is_near(4_000));
        pages.begin(4_000);
        assert!(pages.is_near(3_999));
        assert!(pages.is_near(4_001));
        assert!(!pages.is_near(4_002));
    }

    #[test]
    fn fetches_what_is_on_screen_first_then_neighbours() {
        let pages = Pages::new(page(0, 256), None);
        // Looking at rows 800..840: page 3 (rows 768..1024) is on screen.
        assert_eq!(pages.next(&(800..840)), Some(3));
        let mut pages = pages;
        pages.begin(3);
        assert_eq!(pages.next(&(800..840)), Some(2), "then the one before");
        pages.begin(2);
        assert_eq!(pages.next(&(800..840)), Some(4), "then the one after");
        pages.begin(4);
        assert_eq!(pages.next(&(800..840)), None);
    }

    #[test]
    fn a_short_page_marks_the_end_and_nothing_past_it_is_fetched() {
        let mut pages = Pages::new(page(0, 256), None);
        assert_eq!(pages.extent(), 512, "room to scroll on");
        pages.insert(1, page(1, 10), &(256..300));
        assert_eq!(pages.len(), Some(266));
        assert_eq!(pages.extent(), 266);
        assert_eq!(pages.next(&(250..266)), None);
        assert!(pages.row(265).is_some() && pages.row(266).is_none());
    }

    #[test]
    fn a_stopped_result_ends_at_its_last_row_held() {
        // A result longer than its first page, released before its end was
        // seen: it showed a page of empty rows past its last.
        let mut pages = Pages::new(page(0, 256), None);
        pages.insert(1, page(1, 256), &(256..300));
        pages.stop();
        assert_eq!(pages.extent(), 512);
        assert_eq!(pages.furthest(), 512);
        assert_eq!(pages.next(&(480..512)), None, "nothing more is fetched");
    }

    #[test]
    fn far_pages_go_when_over_budget_and_visible_ones_stay() {
        let one = page(0, 256).weight();
        let mut pages = Pages::with_budget(page(0, 256), None, one * 3);
        for index in 1..=10 {
            let at = index * u64::from(PAGE_ROWS);
            pages.insert(index, page(index, 256), &(at..at + 40));
        }
        assert!(pages.weight() <= one * 3, "{} pages held", pages.held());
        // The last screen is still there; the first page went.
        assert!(pages.row(10 * 256 + 5).is_some());
        assert!(pages.row(5).is_none());
        // Scrolling back asks for it again.
        assert_eq!(pages.next(&(0..40)), Some(0));
    }

    /// A far page that comes back empty says only that the rows end
    /// before it: the count isn't taken from it, and nothing past it is
    /// asked for.
    #[test]
    fn an_empty_far_page_bounds_the_rows_without_counting_them() {
        let mut pages = Pages::new(page(0, PAGE_ROWS as usize), None);
        pages.begin(40);
        pages.insert(40, page(40, 0), &(0..10));
        assert_eq!(
            (pages.len(), pages.past()),
            (None, Some(40 * u64::from(PAGE_ROWS)))
        );
        let far = 41 * u64::from(PAGE_ROWS);
        assert_eq!(pages.next(&(far..far + 10)), None);
        // The page that holds the end counts the rows.
        pages.insert(30, page(30, 7), &(0..10));
        assert_eq!(pages.len(), Some(30 * u64::from(PAGE_ROWS) + 7));
    }
}
