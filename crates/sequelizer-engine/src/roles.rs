//! Admin's Roles and access, as facts any engine's driver can fill in:
//! the roles and what they are members of, who can read a table's columns
//! (and through which role), row security, and a new role as a person
//! describes it. Personal columns are the ones commented `[pii]`.

/// Every role, and what the page says about them all.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Roles {
    /// Roles people made, logins first, then by name.
    pub roles: Vec<Role>,
    /// Built-in roles (`pg_*`), left out of the list.
    pub builtin: u32,
    /// Tables with personal columns, most first: where "who can see" is
    /// worth asking.
    pub personal_tables: Vec<PersonalTable>,
    /// What this login may grant when it creates a role.
    pub grantable: Vec<Box<str>>,
}

/// One role.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the server's role attributes, each set on its own"
)]
pub struct Role {
    pub name: Box<str>,
    pub login: bool,
    pub superuser: bool,
    pub create_role: bool,
    pub create_db: bool,
    pub replication: bool,
    pub bypass_rls: bool,
    /// `None`: no limit.
    pub connection_limit: Option<u32>,
    /// When its password stops working, seconds since 1970.
    pub valid_until: Option<i64>,
    /// Its comment, if it has one.
    pub comment: Option<Box<str>>,
    /// Roles it is a member of, built-in ones included.
    pub member_of: Vec<Box<str>>,
    /// How many roles are members of it.
    pub members: u32,
    /// How many personal columns it may read (through any role).
    pub personal: u32,
}

impl Role {
    /// What it is, when nobody wrote a comment.
    #[must_use]
    pub fn about(&self) -> String {
        if let Some(comment) = self.comment.as_deref().filter(|c| !c.trim().is_empty()) {
            return comment.trim().to_owned();
        }
        match (self.superuser, self.login, self.replication) {
            (true, _, _) => "superuser".to_owned(),
            (false, true, true) => "replication login".to_owned(),
            (false, true, false) => "login".to_owned(),
            (false, false, _) => match self.members {
                0 => "group, no members".to_owned(),
                1 => "group of 1 role".to_owned(),
                n => format!("group of {n} roles"),
            },
        }
    }

    /// Its flags worth a look, most powerful first.
    #[must_use]
    pub fn flags(&self) -> Vec<Flag> {
        [
            (self.superuser, Flag::Superuser),
            (
                !self.superuser && self.bypass_rls,
                Flag::BypassesRowSecurity,
            ),
            (!self.superuser && self.create_role, Flag::CreatesRoles),
            (self.personal > 0, Flag::Personal(self.personal)),
        ]
        .into_iter()
        .filter_map(|(on, flag)| on.then_some(flag))
        .collect()
    }
}

/// Something about a role worth a chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flag {
    Superuser,
    BypassesRowSecurity,
    CreatesRoles,
    /// Reads this many personal columns.
    Personal(u32),
}

/// A table with personal columns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonalTable {
    pub schema: Box<str>,
    pub table: Box<str>,
    pub columns: u32,
}

/// Who can read a table, column by column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Who {
    pub schema: Box<str>,
    pub table: Box<str>,
    /// The table's columns, in order: name and whether it is personal.
    pub columns: Vec<(Box<str>, bool)>,
    /// One row per login role that can read at least one column, then
    /// those that can read none.
    pub logins: Vec<WhoLogin>,
    /// Whether row security limits which rows they see.
    pub row_security: bool,
}

/// What one login may read of the table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhoLogin {
    pub login: Box<str>,
    /// One per column of [`Who::columns`].
    pub can: Vec<bool>,
    /// How: the roles whose grants give it (itself included), or why it
    /// needs none (superuser, owner).
    pub via: Vec<Box<str>>,
    /// Of those, the ones that give it personal columns: what a narrower
    /// grant would change.
    pub personal_via: Vec<Box<str>>,
}

impl Who {
    /// The logins that read every personal column, and the roles their
    /// access comes through.
    #[must_use]
    pub fn reading_personal(&self) -> Vec<&WhoLogin> {
        let personal: Vec<usize> = self
            .columns
            .iter()
            .enumerate()
            .filter_map(|(i, (_, p))| p.then_some(i))
            .collect();
        if personal.is_empty() {
            return Vec::new();
        }
        self.logins
            .iter()
            .filter(|w| {
                personal
                    .iter()
                    .all(|&i| w.can.get(i).copied().unwrap_or(false))
            })
            .collect()
    }
}

/// The tables with row security on, and their policies.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RowSecurity {
    pub tables: Vec<SecuredTable>,
    /// Roles that see every row anyway: superusers and BYPASSRLS.
    pub bypass: Vec<Box<str>>,
    /// Policy roles this login may count rows as (it is a member).
    pub settable: Vec<Box<str>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecuredTable {
    pub schema: Box<str>,
    pub table: Box<str>,
    pub owner: Box<str>,
    /// Row security applies to the owner too.
    pub forced: bool,
    /// The planner's estimate.
    pub rows: Option<u64>,
    pub policies: Vec<Policy>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    pub name: Box<str>,
    /// `ALL`, `SELECT`, `INSERT`, `UPDATE` or `DELETE`.
    pub command: Box<str>,
    /// Permissive policies add rows; restrictive ones take them away.
    pub permissive: bool,
    /// `public` when it applies to everyone.
    pub roles: Vec<Box<str>>,
    /// Rows visible when.
    pub using: Option<Box<str>>,
    /// Rows written must pass.
    pub check: Option<Box<str>>,
}

/// A role a person describes on New role.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NewRole {
    pub name: Box<str>,
    pub login: bool,
    /// Typed by the person; sent only as a verifier, never shown.
    pub password: Option<Box<str>>,
    /// `YYYY-MM-DD`: the password stops working then.
    pub valid_until: Option<Box<str>>,
    /// The group whose access it starts with.
    pub member_of: Option<Box<str>>,
    pub connection_limit: Option<u32>,
    pub statement_timeout_s: Option<u32>,
    /// Its transactions are read-only unless it asks otherwise.
    pub read_only: bool,
}

/// What a role can reach: for New role's "it will be able to read".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Reach {
    pub tables: u64,
    pub personal: u64,
}

/// Whether a role name is one a person can be given: not empty, not
/// built in, at most 63 bytes. Any other character is fine: names are
/// always quoted.
#[must_use]
pub fn name_problem(name: &str) -> Option<&'static str> {
    let name = name.trim();
    if name.is_empty() {
        Some("Give the role a name.")
    } else if name.len() > 63 {
        Some("A role's name is at most 63 bytes.")
    } else if name.starts_with("pg_") {
        Some("Names starting pg_ are kept for built-in roles.")
    } else if name.eq_ignore_ascii_case("public") || name.eq_ignore_ascii_case("none") {
        Some("public and none can't be role names.")
    } else {
        None
    }
}

/// Whether a date is `YYYY-MM-DD` with a real month and day.
#[must_use]
pub fn date_problem(date: &str) -> Option<&'static str> {
    let parts: Vec<&str> = date.trim().split('-').collect();
    let ok = match parts.as_slice() {
        [y, m, d] if y.len() == 4 && m.len() == 2 && d.len() == 2 => {
            match (y.parse::<u32>(), m.parse::<u32>(), d.parse::<u32>()) {
                (Ok(y), Ok(m), Ok(d)) => {
                    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
                    let days = match m {
                        2 if leap => 29,
                        2 => 28,
                        4 | 6 | 9 | 11 => 30,
                        1..=12 => 31,
                        _ => 0,
                    };
                    (1..=days).contains(&d)
                }
                _ => false,
            }
        }
        _ => false,
    };
    (!ok).then_some("Write the date as YYYY-MM-DD.")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn role(name: &str) -> Role {
        Role {
            name: name.into(),
            login: true,
            superuser: false,
            create_role: false,
            create_db: false,
            replication: false,
            bypass_rls: false,
            connection_limit: None,
            valid_until: None,
            comment: None,
            member_of: Vec::new(),
            members: 0,
            personal: 0,
        }
    }

    #[test]
    fn a_role_is_described_by_its_comment_or_what_it_is() {
        assert_eq!(role("a").about(), "login");
        let group = Role {
            login: false,
            members: 3,
            ..role("g")
        };
        assert_eq!(group.about(), "group of 3 roles");
        let noted = Role {
            comment: Some(" checkout-api service ".into()),
            ..role("c")
        };
        assert_eq!(noted.about(), "checkout-api service");
        let su = Role {
            superuser: true,
            bypass_rls: true,
            create_role: true,
            ..role("postgres")
        };
        assert_eq!(su.flags(), [Flag::Superuser]);
        let reader = Role {
            personal: 4,
            bypass_rls: true,
            ..role("r")
        };
        assert_eq!(
            reader.flags(),
            [Flag::BypassesRowSecurity, Flag::Personal(4)]
        );
    }

    #[test]
    fn logins_reading_every_personal_column_are_found() {
        let who = Who {
            schema: "billing".into(),
            table: "cards".into(),
            columns: vec![
                ("id".into(), false),
                ("holder".into(), true),
                ("exp".into(), true),
            ],
            logins: vec![
                WhoLogin {
                    login: "support".into(),
                    can: vec![true, true, true],
                    via: vec!["pii_reader".into()],
                    personal_via: vec!["pii_reader".into()],
                },
                WhoLogin {
                    login: "analyst".into(),
                    can: vec![true, false, true],
                    via: vec!["readonly".into()],
                    personal_via: vec![],
                },
            ],
            row_security: false,
        };
        let names: Vec<&str> = who.reading_personal().iter().map(|w| &*w.login).collect();
        assert_eq!(names, ["support"]);
    }

    #[test]
    fn names_and_dates_are_checked_before_any_sql() {
        assert_eq!(name_problem("maria_analyst"), None);
        assert_eq!(name_problem("Maria \"M\""), None);
        assert!(name_problem(" ").is_some());
        assert!(name_problem("pg_mine").is_some());
        assert!(name_problem("PUBLIC").is_some());
        assert!(name_problem(&"x".repeat(64)).is_some());
        assert_eq!(date_problem("2027-03-08"), None);
        assert_eq!(date_problem("2028-02-29"), None);
        assert!(date_problem("2027-02-29").is_some());
        assert!(date_problem("2027-13-01").is_some());
        assert!(date_problem("8 Mar 2027").is_some());
    }
}
