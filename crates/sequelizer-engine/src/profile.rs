//! What is in a table, from the planner's statistics alone: no row is
//! read. Each column's share of nulls, how many distinct values, its
//! commonest values, and how its values spread.
//!
//! Statistics describe a sample taken at the last analysis, so every
//! figure is an estimate, and the screen says so.

use crate::Distinct;

/// The statistics of a table's columns the login may read.
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    /// In the table's order. A column never analysed is left out.
    pub columns: Vec<ColumnProfile>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ColumnProfile {
    pub name: Box<str>,
    pub type_name: Box<str>,
    /// Share of rows that are null, 0 to 1.
    pub null_fraction: f32,
    pub distinct: Option<Distinct>,
    /// Average bytes a value takes.
    pub width: u32,
    /// The commonest values and the share of rows each has, commonest
    /// first.
    pub common: Vec<(Box<str>, f32)>,
    /// How the other values spread.
    pub spread: Spread,
}

/// The bounds of equal-count buckets over the values not among the
/// commonest: each bucket holds as many rows as the next.
#[derive(Debug, Clone, PartialEq)]
pub enum Spread {
    /// No histogram: too few distinct values, or a type without order.
    None,
    /// Numbers, ascending.
    Numbers(Vec<f64>),
    /// Points in time as seconds since 1970, ascending.
    Times(Vec<f64>),
    /// Values with an order but no distance: only the first and last.
    Ordered { first: Box<str>, last: Box<str> },
}

impl ColumnProfile {
    /// The share of rows the commonest values cover together.
    #[must_use]
    pub fn common_share(&self) -> f32 {
        self.common.iter().map(|(_, share)| share).sum()
    }
}

/// A histogram for drawing: equal-width bins from `low` to `high`, each
/// bin's share of the bucketed rows, and what lies above `high`.
#[derive(Debug, Clone, PartialEq)]
pub struct Histogram {
    pub low: f64,
    pub high: f64,
    /// Shares, summing with `above` to 1.
    pub bins: Vec<f64>,
    /// Share of rows above `high`, a long tail cut off so the rest shows.
    pub above: f64,
    pub median: f64,
}

/// The share of rows a long tail may take before it is cut off.
const TAIL: f64 = 0.05;

impl Histogram {
    /// Spreads equal-count bucket `bounds` into `bins` equal-width bins.
    /// A tail of up to 5 % of rows is cut off when that would stretch the
    /// range more than twice. `None` with fewer than two bounds, or no
    /// width.
    #[must_use]
    pub fn from_bounds(bounds: &[f64], bins: usize) -> Option<Self> {
        let finite: Vec<f64> = bounds.iter().copied().filter(|b| b.is_finite()).collect();
        let (&low, &last) = (finite.first()?, finite.last()?);
        let buckets = finite.len().checked_sub(1).filter(|&n| n > 0)?;
        if bins == 0 || last <= low {
            return None;
        }
        #[expect(clippy::cast_precision_loss, reason = "bucket counts are small")]
        let per_bucket = 1.0 / buckets as f64;
        let at = |share: f64| {
            // The bound below which `share` of the rows lie.
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                clippy::cast_precision_loss,
                reason = "an index into a short list"
            )]
            let index = (share * buckets as f64).round() as usize;
            finite.get(index.min(buckets)).copied().unwrap_or(last)
        };
        let cut = at(1.0 - TAIL);
        let high = if cut > low && (last - low) > 2.0 * (cut - low) {
            cut
        } else {
            last
        };
        let width = (high - low) / f64::from(u32::try_from(bins).ok()?);
        let mut shares = vec![0.0; bins];
        let mut above = 0.0;
        for pair in finite.windows(2) {
            let &[from, to] = pair else { continue };
            if from >= high {
                above += per_bucket;
                continue;
            }
            // The part above `high` goes above; the rest spreads evenly.
            let inside_to = to.min(high);
            let span = to - from;
            let outside = if span > 0.0 {
                per_bucket * (to - inside_to) / span
            } else {
                0.0
            };
            above += outside;
            let inside = per_bucket - outside;
            if inside_to <= from {
                // No width: all at one point.
                if let Some(share) = shares.get_mut(bin_of(from, low, width, bins)) {
                    *share += inside;
                }
                continue;
            }
            let (first, last_bin) = (
                bin_of(from, low, width, bins),
                bin_of(inside_to, low, width, bins),
            );
            for (bin, share) in shares.iter_mut().enumerate().take(last_bin + 1).skip(first) {
                let bin_low = low + width * f64::from(u32::try_from(bin).unwrap_or(0));
                let overlap = (inside_to.min(bin_low + width) - from.max(bin_low)).max(0.0);
                *share += inside * overlap / (inside_to - from);
            }
        }
        Some(Self {
            low,
            high,
            bins: shares,
            above,
            median: at(0.5),
        })
    }

    /// The largest bin's share, to scale bars by.
    #[must_use]
    pub fn tallest(&self) -> f64 {
        self.bins.iter().copied().fold(0.0, f64::max)
    }
}

fn bin_of(value: f64, low: f64, width: f64, bins: usize) -> usize {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped to the bins"
    )]
    let bin = ((value - low) / width).floor().max(0.0) as usize;
    bin.min(bins - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn even_buckets_spread_evenly() {
        let h = Histogram::from_bounds(&[0.0, 10.0, 20.0, 30.0, 40.0], 4).unwrap();
        assert!(h.bins.iter().all(|&s| close(s, 0.25)), "{:?}", h.bins);
        assert!(close(h.above, 0.0));
        assert!(close(h.median, 20.0));
        assert!(close(h.tallest(), 0.25));
    }

    #[test]
    fn narrow_buckets_are_dense() {
        // Half the rows between 0 and 1, half between 1 and 9.
        let h = Histogram::from_bounds(&[0.0, 1.0, 9.0], 9).unwrap();
        assert!(close(h.bins[0], 0.5));
        assert!(close(h.bins.iter().skip(1).sum::<f64>(), 0.5));
        assert!(close(h.bins.iter().sum::<f64>() + h.above, 1.0));
    }

    #[test]
    fn a_long_tail_is_cut_off_and_counted_above() {
        // 20 buckets of 1 each from 0 to 20, then one out to 10,000.
        let mut bounds: Vec<f64> = (0..=20).map(f64::from).collect();
        bounds.push(10_000.0);
        let h = Histogram::from_bounds(&bounds, 10).unwrap();
        assert!(h.high < 100.0, "{}", h.high);
        assert!(h.above > 0.0);
        assert!(close(h.bins.iter().sum::<f64>() + h.above, 1.0));
    }

    #[test]
    fn nothing_to_draw_without_two_bounds_and_a_width() {
        assert_eq!(Histogram::from_bounds(&[], 4), None);
        assert_eq!(Histogram::from_bounds(&[3.0], 4), None);
        assert_eq!(Histogram::from_bounds(&[3.0, 3.0], 4), None);
        assert_eq!(Histogram::from_bounds(&[0.0, 1.0], 0), None);
        // Infinities (a float column can hold them) are left out.
        let h = Histogram::from_bounds(&[f64::NEG_INFINITY, 0.0, 1.0, f64::INFINITY], 2).unwrap();
        assert!(close(h.low, 0.0) && close(h.high, 1.0));
    }

    #[test]
    fn repeated_bounds_put_a_bucket_at_one_point() {
        let h = Histogram::from_bounds(&[0.0, 5.0, 5.0, 10.0], 2).unwrap();
        assert!(close(h.bins.iter().sum::<f64>(), 1.0));
        // The middle bucket (5 to 5) lands in the upper bin.
        assert!(h.bins[1] > h.bins[0]);
    }

    #[test]
    fn the_commonest_values_cover_their_shares() {
        let column = ColumnProfile {
            name: "status".into(),
            type_name: "text".into(),
            null_fraction: 0.0,
            distinct: Some(Distinct::Count(3.0)),
            width: 6,
            common: vec![("paid".into(), 0.6), ("pending".into(), 0.3)],
            spread: Spread::None,
        };
        assert!((column.common_share() - 0.9).abs() < 1e-6);
    }
}
