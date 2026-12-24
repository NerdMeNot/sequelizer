//! Where tiles sit: twelve columns, and rows as deep as they need. Tiles
//! never overlap and never float: each rises until another stops it.
//! Every move gives a new arrangement; none changes the one it was given.

/// The columns a dashboard has.
pub const COLUMNS: u16 = 12;

/// A tile's place, in columns and rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Spot {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

impl Spot {
    #[must_use]
    pub const fn new(x: u16, y: u16, w: u16, h: u16) -> Self {
        Self { x, y, w, h }
    }

    /// The first row under it.
    #[must_use]
    pub const fn foot(self) -> u16 {
        self.y.saturating_add(self.h)
    }

    const fn end(self) -> u16 {
        self.x.saturating_add(self.w)
    }

    const fn at_row(self, y: u16) -> Self {
        Self { y, ..self }
    }

    #[must_use]
    pub const fn overlaps(self, other: Self) -> bool {
        self.x < other.end()
            && other.x < self.end()
            && self.y < other.foot()
            && other.y < self.foot()
    }

    /// Inside the columns, and no smaller than `least`.
    #[must_use]
    pub fn within(self, least: (u16, u16)) -> Self {
        let w = self.w.clamp(least.0.min(COLUMNS), COLUMNS);
        Self {
            x: self.x.min(COLUMNS - w),
            y: self.y,
            w,
            h: self.h.max(least.1).max(1),
        }
    }
}

/// A tile, by its id, and where it sits.
pub type Placed = (u32, Spot);

/// A way to move or stretch by the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    Left,
    Right,
    Up,
    Down,
}

fn hits(placed: &[Placed], spot: Spot) -> bool {
    placed.iter().any(|(_, other)| other.overlaps(spot))
}

/// The first row at or under `spot`'s own where it is clear of `placed`.
fn cleared(placed: &[Placed], spot: Spot) -> Spot {
    // Each step goes under a tile it hit, so it ends.
    std::iter::successors(Some(spot), |spot| {
        placed
            .iter()
            .filter(|(_, other)| other.overlaps(*spot))
            .map(|(_, other)| spot.at_row(other.foot()))
            .min_by_key(|next| next.y)
    })
    .last()
    .unwrap_or(spot)
}

/// Closes the gaps: each tile rises until something stops it.
#[must_use]
pub fn settle(tiles: &[Placed]) -> Vec<Placed> {
    let mut waiting = tiles.to_vec(); // put in order, top first
    waiting.sort_by_key(|(_, spot)| (spot.y, spot.x));
    waiting
        .into_iter()
        .fold(Vec::with_capacity(tiles.len()), |mut done, (id, spot)| {
            let clear = cleared(&done, spot);
            let y = (0..clear.y)
                .rev()
                .take_while(|y| !hits(&done, clear.at_row(*y)))
                .last()
                .unwrap_or(clear.y);
            done.push((id, clear.at_row(y)));
            done
        })
}

/// Puts tile `id` at `spot`; what is in its way moves down. Over one
/// neighbour of its own size, the two change places.
#[must_use]
pub fn place(tiles: &[Placed], id: u32, spot: Spot) -> Vec<Placed> {
    let was = tiles.iter().find(|(known, _)| *known == id);
    let others: Vec<Placed> = tiles.iter().filter(|(k, _)| *k != id).copied().collect();
    let mut over = others.iter().filter(|(_, other)| other.overlaps(spot));
    if let (Some((_, was)), Some((other, theirs)), None) = (was, over.next(), over.next())
        && trades(*was, spot, *theirs)
    {
        let traded: Vec<Placed> = tiles
            .iter()
            .map(|&(known, at)| match known {
                k if k == id => (k, *theirs),
                k if k == *other => (k, *was),
                k => (k, at),
            })
            .collect();
        return settle(&traded);
    }
    let others = settle(&others);
    // Past the middle of the one under it, it goes below that one.
    let y = others
        .iter()
        .find(|(_, o)| o.overlaps(spot) && spot.y > o.y && (spot.y - o.y) * 2 >= o.h)
        .map_or(spot.y, |(_, o)| o.foot());
    let made_way = others
        .into_iter()
        .fold(vec![(id, spot.at_row(y))], |mut done, (known, at)| {
            done.push((known, cleared(&done, at)));
            done
        });
    settle(&made_way)
}

/// Whether a tile that was at `was`, now over `theirs`, changes places
/// with it: they are one size, and it is at least half over it.
const fn trades(was: Spot, spot: Spot, theirs: Spot) -> bool {
    let one_size = theirs.w == spot.w && theirs.h == spot.h && was.w == spot.w && was.h == spot.h;
    one_size && theirs.x.abs_diff(spot.x) * 2 <= spot.w && theirs.y.abs_diff(spot.y) * 2 <= spot.h
}

/// The first place `size` fits, from the top left.
#[must_use]
pub fn free(tiles: &[Placed], size: (u16, u16)) -> Spot {
    let w = size.0.clamp(1, COLUMNS);
    let under = foot(tiles);
    (0..under)
        .flat_map(|y| (0..=COLUMNS - w).map(move |x| Spot::new(x, y, w, size.1)))
        .find(|spot| !hits(tiles, *spot))
        .unwrap_or_else(|| Spot::new(0, under, w, size.1))
}

/// The rows the tiles take.
#[must_use]
pub fn foot(tiles: &[Placed]) -> u16 {
    tiles.iter().map(|(_, spot)| spot.foot()).max().unwrap_or(0)
}

/// Where tile `id` goes one step `way`: a column aside, or past its
/// neighbour above or below. `None` where there is nowhere to go.
#[must_use]
pub fn stepped(tiles: &[Placed], id: u32, way: Way) -> Option<Spot> {
    let (_, now) = *tiles.iter().find(|(known, _)| *known == id)?;
    let beside = tiles
        .iter()
        .filter(|(known, o)| *known != id && o.x < now.end() && now.x < o.end())
        .map(|(_, spot)| *spot);
    let next = match way {
        Way::Left => Spot {
            x: now.x.saturating_sub(1),
            ..now
        },
        Way::Right => Spot {
            x: (now.x + 1).min(COLUMNS.saturating_sub(now.w)),
            ..now
        },
        Way::Up => {
            let above = beside.filter(|o| o.foot() <= now.y).max_by_key(|o| o.y)?;
            now.at_row(above.y)
        }
        Way::Down => {
            let below = beside.filter(|o| o.y >= now.foot()).min_by_key(|o| o.y)?;
            now.at_row(below.foot().saturating_sub(now.h))
        }
    };
    (next != now).then_some(next)
}

/// `spot` one step larger or smaller `way`, no smaller than `least`.
#[must_use]
pub fn stretched(spot: Spot, way: Way, least: (u16, u16)) -> Spot {
    let (w, h) = match way {
        Way::Left => (spot.w.saturating_sub(1), spot.h),
        Way::Right => (spot.w + 1, spot.h),
        Way::Up => (spot.w, spot.h.saturating_sub(1)),
        Way::Down => (spot.w, spot.h.saturating_add(1)),
    };
    Spot {
        w: w.max(least.0).min(COLUMNS.saturating_sub(spot.x)),
        h: h.max(least.1),
        ..spot
    }
}
