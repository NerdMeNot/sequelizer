//! The places in Sequelizer the assistant may send the person to.
//!
//! The assistant never moves anyone: it writes a link in its answer,
//! `[Open Monitor](sequelizer:monitor)`, and the app shows
//! a button the person may press. Only the places listed here become
//! buttons; any other link stays plain words.

use crate::brief::Behind;

/// Where a link may lead. Engine-neutral: a screen the app has, not a
/// statement to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place<'a> {
    /// A new query tab.
    Query,
    /// The database's own page.
    Database,
    /// The Saved SQL list.
    Saved,
    /// The server as it is now.
    Monitor,
    /// What would make the server faster.
    Optimise,
    /// One table's screen, by its name as written (`sales.orders`), or at
    /// one of its columns (`sales.orders.status`).
    Table(&'a str),
}

impl<'a> Place<'a> {
    /// The place a link's target names, if it is one: `sequelizer:` then
    /// `query`, `database`, `saved`, `monitor`, `optimise` or
    /// `table/<schema.table>`, a column after it or not.
    #[must_use]
    pub fn parse(target: &'a str) -> Option<Self> {
        let id = target.trim().strip_prefix("sequelizer:")?;
        match id {
            "query" => Some(Self::Query),
            // What it was called in conversations kept before.
            "database" | "overview" => Some(Self::Database),
            "saved" => Some(Self::Saved),
            // The others led to pages of an Admin section there was once.
            "monitor" | "admin/overview" | "admin/sessions" => Some(Self::Monitor),
            "optimise" | "admin/health" | "admin/maintenance" => Some(Self::Optimise),
            _ => {
                let table = id.strip_prefix("table/")?.trim();
                (!table.is_empty() && !table.contains(char::is_whitespace))
                    .then_some(Self::Table(table))
            }
        }
    }

    /// What the button says: the app's own words, never the model's.
    #[must_use]
    pub fn button(&self) -> String {
        match self {
            Self::Query => "Open a new query tab".to_owned(),
            Self::Database => "Open the database's page".to_owned(),
            Self::Saved => "Open Saved SQL".to_owned(),
            Self::Monitor => "Open Monitor".to_owned(),
            Self::Optimise => "Open Optimise".to_owned(),
            Self::Table(name) => format!("Open {name}"),
        }
    }
}

/// The brief's list of places, and how what no screen does is done.
pub(crate) fn write_places(text: &mut String, on: Behind) {
    text.push_str(
        "\nSequelizer's screens. When a question is better answered or acted on in another screen than the one the person is on, answer what you can in a sentence or two, then link to it on its own line as [Open <screen>](sequelizer:<id>). The person decides whether to go; a link never does anything by itself. Link only to these, and only when it helps:\n\
         - query: a new query tab, to write and run SQL\n\
         - database: the database's own page (its tables, most used first, and what they mean)\n\
         - saved: the SQL the person saved\n",
    );
    if on == Behind::Lake {
        text.push_str(
            "- table/<schema.table>: one table's columns, data, history of changes and files; add .<column> to point at one column\n\
             - No screen changes the lake: its upkeep (merging files, letting go of old snapshots) and putting a table back as it was are SQL the person runs in Query. Asked for one, write it, and say in a line what it changes, never that it has run.\n",
        );
        text.push_str(on.rule());
        return;
    }
    if !on.is_server() {
        text.push_str(
            "- table/<schema.table>: one table's columns, data, keys and indexes; add .<column> to point at one column\n\
             - No screen changes the database's structure: that is SQL the person runs in Query. Asked for it, write it, and say in a line what it changes, never that it has run.\n",
        );
        text.push_str(on.rule());
        return;
    }
    if on != Behind::Server {
        text.push_str(
            "- monitor: the server now: who is connected, what runs, who waits on whom, replicas\n\
             - optimise: what would make it faster: slow queries, indexes to add or drop\n\
             - table/<schema.table>: one table's columns, data, indexes and grants; add .<column> to point at one column\n\
             - No screen changes the server. Users, grants, server settings, events, OPTIMIZE TABLE and ending a session (KILL) are done by SQL the person runs in Query, as far as this connection's login may. Asked for one, write that SQL: each statement whole and in a ```sql block, with the least rights that do what was asked. Say in a line what it changes and what rights it needs, never that it has run. Never make up a password: write 'choose-a-password' for the person to replace.\n",
        );
        text.push_str(on.rule());
        return;
    }
    text.push_str(
        "- monitor: the server now: who is connected, what runs, who waits on whom, replicas\n\
         - optimise: what would make it faster: slow queries, indexes to add or drop, tables to vacuum\n\
         - table/<schema.table>: one table's columns, data, indexes and grants; add .<column> to point at one column\n",
    );
    text.push_str(
        "No screen changes the server. Roles and logins, grants, row security, server settings, vacuum and ending a session are done by SQL the person runs in Query, as far as this connection's login may. Asked for one, write that SQL: each statement whole and in a ```sql block, with the least rights that do what was asked, to a role rather than each login where that fits. Say in a line what it changes and what rights it needs, never that it has run. Never make up a password: write 'choose-a-password' for the person to replace.\n",
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_places_parse() {
        // Kept conversations still lead somewhere.
        assert_eq!(
            Place::parse("sequelizer:admin/sessions"),
            Some(Place::Monitor)
        );
        assert_eq!(
            Place::parse("sequelizer:admin/maintenance"),
            Some(Place::Optimise)
        );
        assert_eq!(Place::parse("sequelizer:admin/roles"), None);
        assert_eq!(
            Place::parse("sequelizer:table/sales.orders"),
            Some(Place::Table("sales.orders"))
        );
        assert_eq!(Place::parse("sequelizer:query"), Some(Place::Query));
        assert_eq!(Place::parse("sequelizer:monitor"), Some(Place::Monitor));
        assert_eq!(Place::parse("sequelizer:optimise"), Some(Place::Optimise));
        assert_eq!(Place::parse("sequelizer:admin/drop-everything"), None);
        assert_eq!(Place::parse("https://example.com"), None);
        assert_eq!(Place::parse("sequelizer:table/"), None);
        assert_eq!(Place::parse("sequelizer:table/a b"), None);
    }

    #[test]
    fn buttons_use_the_apps_words() {
        assert_eq!(Place::Monitor.button(), "Open Monitor");
        assert_eq!(Place::Table("sales.orders").button(), "Open sales.orders");
    }

    #[test]
    fn what_no_screen_does_is_written_as_sql() {
        let mut text = String::new();
        write_places(&mut text, Behind::Server);
        assert!(text.contains("grants, row security, server settings"));
        assert!(
            !text.contains("admin/"),
            "there is no Admin to send anyone to"
        );
    }
}
