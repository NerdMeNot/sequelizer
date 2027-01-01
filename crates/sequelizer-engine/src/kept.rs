//! Rows already read, kept so that going back to them is free: within a
//! budget, whatever the size of the result and however far into it a
//! person jumps. Every driver that reads forwards keeps its rows here.

use std::collections::VecDeque;

use crate::result::{Cell, Page};

/// What is kept of a query that can run again.
const BUDGET: usize = 32 * 1024 * 1024;

/// Consecutive pages of a result, the last of them the newest read.
#[derive(Debug, Default)]
pub struct Kept {
    pages: VecDeque<Page>,
    /// What all but a page still filling weigh.
    bytes: usize,
}

impl Kept {
    /// The first row kept, if any is.
    #[must_use]
    pub fn start(&self) -> Option<u64> {
        self.pages.front().map(|page| page.start)
    }

    #[must_use]
    pub const fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn clear(&mut self) {
        self.pages.clear();
        self.bytes = 0;
    }

    /// Keeps `page`, which follows what is kept.
    pub fn add(&mut self, page: Page) {
        if page.rows() > 0 {
            let page = page.fitted();
            self.bytes = self.bytes.saturating_add(page.weight());
            self.pages.push_back(page);
        }
    }

    /// Lets go of what is before `start`, while there is too much. The
    /// newest page stays. Called as rows are read, not once before: a jump
    /// of millions of rows passes by all of them.
    pub fn forget_before(&mut self, start: u64) {
        while self.bytes > BUDGET
            && self.pages.len() > 1
            && self.pages.front().is_some_and(|page| end_of(page) <= start)
        {
            if let Some(page) = self.pages.pop_front() {
                self.bytes = self.bytes.saturating_sub(page.weight());
            }
        }
    }

    /// The cells of `row`, `columns` of them; none where it isn't kept.
    pub fn row(&self, row: u64, columns: usize) -> impl Iterator<Item = Cell<'_>> {
        let at = self.pages.partition_point(|page| end_of(page) <= row);
        let page = self.pages.get(at);
        let within = page.and_then(|page| usize::try_from(row.checked_sub(page.start)?).ok());
        (0..columns).map_while(move |column| page?.cell(within?, column))
    }
}

/// The row after `page`'s last.
fn end_of(page: &Page) -> u64 {
    page.start.saturating_add(page.row_count())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(start: u64, rows: u64, text: &str) -> Page {
        let cells = (0..rows).map(|_| Some(text));
        Page::from_cells(start, 1, cells).unwrap()
    }

    #[test]
    fn a_long_jump_keeps_no_more_than_the_budget() {
        // Every row passed on the way to the end of a large result was kept.
        let text = "x".repeat(1_000);
        let (mut kept, wanted) = (Kept::default(), 200 * 1_024);
        let mut most = 0;
        for at in 0..200 {
            kept.add(page(at * 1_024, 1_024, &text));
            kept.forget_before(wanted - 100);
            most = most.max(kept.bytes());
        }
        assert!(most <= BUDGET + 2 * 1_024 * 1_100, "{most}");
        // What was asked for is there; what was passed first is not.
        assert_eq!(kept.row(wanted - 1, 1).count(), 1);
        assert_eq!(kept.row(0, 1).count(), 0);
        assert!(kept.start().unwrap() > 100 * 1_024);
    }

    #[test]
    fn what_is_asked_for_stays_whatever_it_weighs() {
        let text = "x".repeat(4_000);
        let mut kept = Kept::default();
        for at in 0..20 {
            kept.add(page(at * 1_024, 1_024, &text));
            kept.forget_before(0);
        }
        assert!(kept.bytes() > BUDGET);
        assert_eq!(kept.row(0, 1).count(), 1);
        kept.clear();
        assert_eq!((kept.bytes(), kept.start()), (0, None));
    }
}
