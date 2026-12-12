//! Whether two databases look like environments of one: the share of this
//! one's tables, by schema and name, that the other also has. Read from
//! catalogs already cached, never from either server.

use crate::Catalog;

/// How much of one catalog another shares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Likeness {
    /// Tables of this catalog the other has too.
    pub shared: usize,
    /// Tables of this catalog.
    pub total: usize,
}

impl Likeness {
    /// Fewer tables than this and a match says little.
    pub const FEWEST: usize = 3;

    /// Seven in ten of its tables, or more, and at least a few: worth
    /// asking a person. Never decided by names alone.
    #[must_use]
    pub const fn looks_alike(self) -> bool {
        self.total >= Self::FEWEST && self.shared * 10 >= self.total * 7
    }
}

/// How much of `this` catalog `other` shares.
#[must_use]
pub fn likeness(this: &Catalog, other: &Catalog) -> Likeness {
    let mut theirs: Vec<(&str, &str)> = other
        .tables()
        .iter()
        .map(|t| (&*t.name.schema, &*t.name.table))
        .collect();
    theirs.sort_unstable();
    let shared = this
        .tables()
        .iter()
        .filter(|t| {
            theirs
                .binary_search(&(&*t.name.schema, &*t.name.table))
                .is_ok()
        })
        .count();
    Likeness {
        shared,
        total: this.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Name, Table};

    fn catalog(names: &[&str]) -> Catalog {
        Catalog::new(
            names
                .iter()
                .map(|n| Table::new(Name::new("public", n), Vec::new()))
                .collect(),
        )
    }

    #[test]
    fn seven_in_ten_tables_shared_looks_alike() {
        let orders = catalog(&["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"]);
        let staging = catalog(&["a", "b", "c", "d", "e", "f", "g", "x", "y"]);
        assert_eq!(
            likeness(&orders, &staging),
            Likeness {
                shared: 7,
                total: 10
            }
        );
        assert!(likeness(&orders, &staging).looks_alike());
        let other = catalog(&["a", "b", "c", "d", "e", "f", "z", "x", "y"]);
        assert!(!likeness(&orders, &other).looks_alike());
    }

    #[test]
    fn a_tiny_or_empty_database_never_looks_like_another() {
        let two = catalog(&["a", "b"]);
        assert!(!likeness(&two, &two).looks_alike());
        let empty = catalog(&[]);
        assert!(!likeness(&empty, &two).looks_alike());
    }

    #[test]
    fn the_same_name_in_another_schema_is_another_table() {
        let mine = Catalog::new(vec![Table::new(
            Name::new("billing", "refunds"),
            Vec::new(),
        )]);
        let theirs = catalog(&["refunds"]);
        assert_eq!(likeness(&mine, &theirs).shared, 0);
    }
}
