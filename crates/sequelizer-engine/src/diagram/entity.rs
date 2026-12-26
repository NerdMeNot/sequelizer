//! What a diagram draws: a card a table, a line a key.

use super::{Card, Line, Placed, Spot, line, place};

/// A card's width, its name's line, a column's line, and the line that
/// says how many columns it leaves out.
pub const WIDTH: f32 = 240.;
pub const HEAD: f32 = 34.;
pub const ROW: f32 = 22.;
pub const FOOT: f32 = 24.;
/// Under the last column.
pub const UNDER: f32 = 6.;

/// Which columns the cards list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Lists {
    /// Those a key is held by or points to.
    #[default]
    Keys,
    All,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Field {
    pub name: Box<str>,
    /// Its type, by the shorter of its names.
    pub type_name: Box<str>,
    /// It holds a key, and one points to it.
    pub holds: bool,
    pub pointed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Entity {
    pub schema: Box<str>,
    pub name: Box<str>,
    /// As people read it: with its schema where that is another one.
    pub called: Box<str>,
    pub rows: Option<u64>,
    pub fields: Vec<Field>,
    /// In another schema than the one drawn: here as something points to
    /// it, with only the columns that are pointed to.
    pub outside: bool,
}

impl Entity {
    /// The columns its card lists, with their places among all.
    pub fn listed(&self, lists: Lists) -> impl Iterator<Item = (usize, &Field)> {
        let keyed = move |field: &Field| lists == Lists::All || field.holds || field.pointed;
        let fields = self.fields.iter().enumerate();
        fields.filter(move |(_, field)| keyed(field))
    }

    /// How many columns its card leaves out.
    #[must_use]
    pub fn left_out(&self, lists: Lists) -> usize {
        self.fields.len() - self.listed(lists).count()
    }

    #[must_use]
    pub fn height(&self, lists: Lists) -> f32 {
        let rows = self.listed(lists).fold(0., |tall, _| tall + ROW);
        let foot = if self.left_out(lists) > 0 { FOOT } else { 0. };
        let under = if rows > 0. && foot == 0. { UNDER } else { 0. };
        HEAD + rows + foot + under
    }

    /// How far down its card column `at` is; its name's line where the
    /// card doesn't list it.
    #[must_use]
    pub fn down_to(&self, at: Option<usize>, lists: Lists) -> f32 {
        let row = at.and_then(|at| self.listed(lists).position(|(listed, _)| listed == at));
        let Some(row) = row else {
            return HEAD / 2.;
        };
        (0..row).fold(HEAD + ROW / 2., |down, _| down + ROW)
    }
}

/// A key: from the table that holds it to the one it points to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    pub from: usize,
    pub to: usize,
    /// Its first column on each side: where its line goes.
    pub column: Option<usize>,
    pub target: Option<usize>,
    /// Its columns as they are said: `customer_id`.
    pub said: Box<str>,
    /// The database keeps it; else people only say that it is so.
    pub declared: bool,
}

/// A schema as it is drawn.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Diagram {
    pub entities: Vec<Entity>,
    pub keys: Vec<Key>,
}

impl Diagram {
    /// Where every table goes, in about `room` across.
    #[must_use]
    pub fn place(&self, lists: Lists, room: f32) -> Placed {
        let heights: Vec<f32> = self.entities.iter().map(|e| e.height(lists)).collect();
        let keys: Vec<_> = self.keys.iter().map(|key| (key.from, key.to)).collect();
        place(&heights, WIDTH, &keys, room)
    }

    /// The card of table `at`, standing on `spots`.
    #[must_use]
    pub fn card(&self, at: usize, spots: &[Spot], lists: Lists) -> Option<Card> {
        Some(Card {
            at: *spots.get(at)?,
            width: WIDTH,
            height: self.entities.get(at)?.height(lists),
        })
    }

    /// The line of `key`, its cards standing on `spots`.
    #[must_use]
    pub fn line(&self, key: &Key, spots: &[Spot], lists: Lists) -> Option<Line> {
        let end = |table: usize, column: Option<usize>| {
            let down = self.entities.get(table)?.down_to(column, lists);
            Some((self.card(table, spots, lists)?, down))
        };
        Some(line(end(key.from, key.column)?, end(key.to, key.target)?))
    }

    /// How far right and down the cards go.
    #[must_use]
    pub fn extent(&self, spots: &[Spot], lists: Lists) -> (f32, f32) {
        let cards = (0..self.entities.len()).filter_map(|at| self.card(at, spots, lists));
        cards.fold((0., 0.), |(right, low), card| {
            (
                f32::max(right, card.at.x + card.width),
                f32::max(low, card.at.y + card.height),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_lists_its_keys_or_every_column_and_a_line_finds_its_own() {
        let field = |name: &str, holds| Field {
            name: name.into(),
            holds,
            ..Field::default()
        };
        let orders = Entity {
            fields: vec![
                field("id", false),
                field("customer_id", true),
                field("note", false),
            ],
            ..Entity::default()
        };
        assert_eq!(orders.left_out(Lists::Keys), 2);
        assert_eq!(orders.height(Lists::Keys), HEAD + ROW + FOOT);
        assert_eq!(orders.height(Lists::All), HEAD + 3. * ROW + UNDER);
        assert_eq!(orders.down_to(Some(1), Lists::Keys), HEAD + ROW / 2.);
        assert_eq!(orders.down_to(Some(1), Lists::All), HEAD + 1.5 * ROW);
        // One not listed is met at the table's name.
        assert_eq!(orders.down_to(Some(2), Lists::Keys), HEAD / 2.);
        assert_eq!(Entity::default().height(Lists::All), HEAD);
    }
}
