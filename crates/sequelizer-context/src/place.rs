//! The places in Sequelizer the assistant may send the person to.
//!
//! The assistant never moves anyone: it writes a link in its answer,
//! `[Open Sessions and locks](sequelizer:admin/sessions)`, and the app shows
//! a button the person may press. Only the places listed here become
//! buttons; any other link stays plain words.

use std::fmt::Write as _;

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
    /// One of Admin's pages.
    Admin(AdminPage),
}

/// Admin's pages, as the person sees them listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminPage {
    Overview,
    Health,
    Sessions,
    Maintenance,
    Settings,
    Roles,
    Access,
}

impl AdminPage {
    pub const ALL: [Self; 7] = [
        Self::Overview,
        Self::Health,
        Self::Sessions,
        Self::Maintenance,
        Self::Settings,
        Self::Roles,
        Self::Access,
    ];

    /// The page's name in Admin's list.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Overview => "Admin overview",
            Self::Health => "Health",
            Self::Sessions => "Sessions and locks",
            Self::Maintenance => "Maintenance",
            Self::Settings => "Server settings",
            Self::Roles => "Roles and access",
            Self::Access => "This login's access",
        }
    }

    const fn id(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Health => "health",
            Self::Sessions => "sessions",
            Self::Maintenance => "maintenance",
            Self::Settings => "settings",
            Self::Roles => "roles",
            Self::Access => "access",
        }
    }

    /// What the page is for, so the model knows when to send someone.
    const fn purpose(self) -> &'static str {
        match self {
            Self::Overview => "what needs an admin now, most urgent first",
            Self::Health => {
                "where the database spends its time, slow statements, vacuum and freeze, replication"
            }
            Self::Sessions => {
                "who is connected and doing what, sessions blocking others, ending or cancelling one"
            }
            Self::Maintenance => "vacuum, analyze and freeze jobs, with their locks, to run",
            Self::Settings => "the server's configuration, what is worth changing, changing it",
            Self::Roles => {
                "roles and logins, who can read a table's columns, row security, creating a role"
            }
            Self::Access => "what the login Admin uses may see and do, and the grant for the rest",
        }
    }
}

impl<'a> Place<'a> {
    /// The place a link's target names, if it is one: `sequelizer:` then
    /// `query`, `database`, `saved`, `monitor`, `optimise`,
    /// `table/<schema.table>`,
    /// a column after it or not, or
    /// `admin/<page>`.
    #[must_use]
    pub fn parse(target: &'a str) -> Option<Self> {
        let id = target.trim().strip_prefix("sequelizer:")?;
        match id {
            "query" => Some(Self::Query),
            // What it was called in conversations kept before.
            "database" | "overview" => Some(Self::Database),
            "saved" => Some(Self::Saved),
            "monitor" => Some(Self::Monitor),
            "optimise" => Some(Self::Optimise),
            _ => {
                if let Some(table) = id.strip_prefix("table/") {
                    let table = table.trim();
                    return (!table.is_empty() && !table.contains(char::is_whitespace))
                        .then_some(Self::Table(table));
                }
                let page = id.strip_prefix("admin/")?;
                AdminPage::ALL
                    .into_iter()
                    .find(|p| p.id() == page)
                    .map(Self::Admin)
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
            Self::Admin(page) => format!("Open {}", page.title()),
        }
    }
}

/// The brief's list of places, Admin's only where the connection has it.
pub(crate) fn write_places(text: &mut String, admin: bool) -> std::fmt::Result {
    text.push_str(
        "\nSequelizer's screens. When a question is better answered or acted on in another screen than the one the person is on, answer what you can in a sentence or two, then link to it on its own line as [Open <screen>](sequelizer:<id>). The person decides whether to go; a link never does anything by itself. Link only to these, and only when it helps:\n\
         - query: a new query tab, to write and run SQL\n\
         - database: the database's own page (its tables, most used first, and what they mean)\n\
         - saved: the SQL the person saved\n\
         - monitor: the server now: who is connected, what runs, who waits on whom, replicas\n\
         - optimise: what would make it faster: slow queries, indexes to add or drop, tables to vacuum\n\
         - table/<schema.table>: one table's columns, data, indexes and grants; add .<column> to point at one column\n",
    );
    if admin {
        for page in AdminPage::ALL {
            writeln!(text, "- admin/{}: {}", page.id(), page.purpose())?;
        }
        text.push_str("Admin actions (ending a session, vacuum, settings, roles) are the person's: send them to the page, never do it or say it is done.\n");
    } else {
        text.push_str("This connection has no Admin pages. Ending sessions, vacuum, server settings and roles need an admin: write the SQL for the person to hand to one, and say it needs an admin's rights.\n");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_places_parse() {
        assert_eq!(
            Place::parse("sequelizer:admin/sessions"),
            Some(Place::Admin(AdminPage::Sessions))
        );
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
        assert_eq!(
            Place::Admin(AdminPage::Sessions).button(),
            "Open Sessions and locks"
        );
        assert_eq!(Place::Table("sales.orders").button(), "Open sales.orders");
    }

    #[test]
    fn admin_pages_are_listed_only_where_there_is_admin() {
        let mut with = String::new();
        write_places(&mut with, true).unwrap();
        assert!(with.contains("admin/sessions"));
        let mut without = String::new();
        write_places(&mut without, false).unwrap();
        assert!(!without.contains("admin/"));
        assert!(without.contains("table/<schema.table>"));
    }
}
